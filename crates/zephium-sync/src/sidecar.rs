//! The sidecar `sync.sqlite`: sync state kept beside a store, never in it.
//!
//! On the Mac it holds the Mac id, the on/off flag, the paired devices with
//! their secrets and the tombstones phones sent. On a phone it holds the
//! cursors for its Mac, its own tombstones waiting to be sent and those the
//! Mac relayed. The file is created owner-only (0600).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use zeroize::Zeroizing;

use crate::auth::{self, RandomError, SECRET_BYTES};
use crate::library::{Outcome, Removed, TrashEntry, MAX_TRASH_ENTRIES, TRASH_KEEP_SECS};
use crate::presence::{DeviceView, Presence, PresenceTab};
use crate::wire::{Coverage, Tombstone};

/// The kind a linked device that never named one is listed as.
const DEFAULT_KIND: &str = "Phone";

/// 4 added the approval columns of `pending_links`; a device with no
/// pending row (every device paired before) stays linked.
const SCHEMA_VERSION: i64 = 4;
/// Devices one Mac may pair.
pub const MAX_DEVICES: usize = 16;
/// Characters of a device name.
pub const MAX_DEVICE_NAME_CHARS: usize = 64;
/// How long a new pairing waits for its device to ask, and then for the
/// owner to approve it. Past it the pairing is refused and removed, so a code
/// nobody scanned, a request nobody approved, or a code seen by someone else
/// later, opens nothing.
pub const LINK_TTL_SECS: i64 = 10 * 60;
/// Tombstones kept; past this the oldest go, and a visit they covered could
/// come back from a device that was offline the whole time.
pub const MAX_TOMBSTONES: i64 = 10_000;
/// The origin of a phone's own tombstones.
pub(crate) const LOCAL_ORIGIN: &str = "local";
/// The origin of tombstones a phone received from its Mac.
pub(crate) const MAC_ORIGIN: &str = "mac";

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS devices (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        secret BLOB NOT NULL,
        created_at INTEGER NOT NULL,
        last_seen INTEGER,
        history_cursor INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE IF NOT EXISTS tombstones (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        origin TEXT NOT NULL,
        kind TEXT NOT NULL,
        url TEXT NOT NULL DEFAULT '',
        start_at INTEGER NOT NULL DEFAULT 0,
        end_at INTEGER NOT NULL DEFAULT 0,
        at INTEGER NOT NULL DEFAULT 0,
        UNIQUE (kind, url, start_at, end_at, at)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS peers (
        mac_id TEXT PRIMARY KEY,
        mac_profile TEXT,
        mac_cursor INTEGER NOT NULL DEFAULT 0,
        tombstone_cursor INTEGER NOT NULL DEFAULT 0,
        local_profile TEXT,
        local_cursor INTEGER NOT NULL DEFAULT 0,
        sent_tombstone_cursor INTEGER NOT NULL DEFAULT 0,
        last_sync INTEGER
    ) STRICT;
    CREATE TABLE IF NOT EXISTS echoes (
        id INTEGER PRIMARY KEY
    ) STRICT;
    CREATE TABLE IF NOT EXISTS pending_links (
        device_id TEXT PRIMARY KEY,
        created_at INTEGER NOT NULL,
        share TEXT,
        value TEXT,
        asked_at INTEGER,
        contested INTEGER NOT NULL DEFAULT 0,
        model TEXT
    ) STRICT;
";

/// The library tables: added to version 4 files as they are, with no version
/// change, so a build from before them still opens the file.
const LIBRARY_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS presence (
        device_id TEXT PRIMARY KEY,
        kind TEXT,
        updated_at INTEGER NOT NULL,
        tabs TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS applied_ops (
        device_id TEXT NOT NULL,
        op_id TEXT NOT NULL,
        outcome TEXT NOT NULL,
        applied_at INTEGER NOT NULL,
        PRIMARY KEY (device_id, op_id)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS sync_trash (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        removed_at INTEGER NOT NULL,
        device TEXT NOT NULL,
        body TEXT NOT NULL
    ) STRICT;
";
/// The tables [`LIBRARY_SCHEMA`] makes.
const LIBRARY_TABLES: [&str; 3] = ["presence", "applied_ops", "sync_trash"];
/// Answered edits remembered, so a resent edit is answered, not applied
/// again; past this the oldest go.
pub const MAX_APPLIED_OPS: i64 = 4096;

/// Columns version 4 added to `pending_links`, for a version 3 file.
const PENDING_COLUMNS: [(&str, &str); 5] = [
    ("share", "TEXT"),
    ("value", "TEXT"),
    ("asked_at", "INTEGER"),
    ("contested", "INTEGER NOT NULL DEFAULT 0"),
    ("model", "TEXT"),
];

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error("sync state storage failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("sync state file failed: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Random(#[from] RandomError),
    #[error("sync state was written by a newer Zephium")]
    Newer,
    #[error("{0}")]
    Invalid(&'static str),
}

/// A paired device as listed; its secret never leaves the sidecar here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: Option<i64>,
    /// The Mac `history.id` this device last said it had taken in.
    pub history_cursor: i64,
    pub pairing: Pairing,
}

impl Device {
    /// Approved by the owner (or paired before approval existed): it syncs.
    pub fn linked(&self) -> bool {
        self.pairing == Pairing::Linked
    }
}

/// How far a device's pairing has come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// Its code was made; no device has asked with it yet. It works until
    /// `expires_at`.
    Waiting { expires_at: i64 },
    /// A device asked to link with the code and waits for the owner.
    Asking(Asking),
    /// Approved: it syncs until removed.
    Linked,
}

/// A device that asked to link, as the owner sees it before approving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asking {
    /// The six digits the device shows too ([`auth::pairing_code`]).
    pub code: String,
    /// When the request stops waiting, in Unix seconds.
    pub expires_at: i64,
    /// A second device asked with the same code, so the code was seen by
    /// more than one device: it cannot be approved.
    pub contested: bool,
    /// What the device said it is, such as "iPad".
    pub model: Option<String>,
}

/// Where a pairing made by [`Sidecar::add_pending_device`] stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// No device asked yet; the code works until `expires_at`.
    Waiting { expires_at: i64 },
    /// A device asked to link; the owner has not approved it.
    Asking(Asking),
    /// Approved by the owner, or paired before approval existed.
    Linked,
    /// Unused or unapproved for [`LINK_TTL_SECS`]; the pairing is now
    /// removed.
    Expired,
    /// No such device: cancelled, rejected, removed or never made.
    Gone,
}

/// What [`Sidecar::ask_to_link`] did with a device's request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskOutcome {
    /// The request waits for the owner; `value` is the Mac's half of the
    /// code and the device key.
    Asked { value: String, expires_at: i64 },
    /// Another device already asked with this code; this one is refused and
    /// the request is marked contested.
    Used,
    /// No code waits for this device (linked, expired or gone).
    NotWaiting,
}

/// What [`Sidecar::approve`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApproveOutcome {
    /// The device is linked and signs with its new key from now on.
    Approved,
    /// Two devices asked with the code: it is not approved.
    Contested,
    /// No request waits: not asked yet, expired, rejected or gone.
    NotAsking,
}

/// A device row with its pending row, if any.
struct Row {
    device: Device,
    secret: Zeroizing<Vec<u8>>,
    pending: Option<PendingRow>,
}

struct PendingRow {
    created_at: i64,
    share: Option<String>,
    value: Option<String>,
    asked_at: Option<i64>,
    contested: bool,
    model: Option<String>,
}

impl PendingRow {
    /// A code waits ten minutes for its device; a request waits ten minutes
    /// from when the device asked.
    fn expires_at(&self) -> i64 {
        self.asked_at
            .unwrap_or(self.created_at)
            .saturating_add(LINK_TTL_SECS)
    }

    fn pairing(&self, secret: &[u8], id: &str) -> Pairing {
        match (&self.share, &self.value) {
            (Some(share), Some(value)) => Pairing::Asking(Asking {
                code: auth::pairing_code(secret, id, share, value),
                expires_at: self.expires_at(),
                contested: self.contested,
                model: self.model.clone(),
            }),
            _ => Pairing::Waiting {
                expires_at: self.expires_at(),
            },
        }
    }
}

const ROW_SELECT: &str =
    "SELECT d.id, d.name, d.created_at, d.last_seen, d.history_cursor, d.secret,
        p.device_id IS NOT NULL, p.created_at, p.share, p.value, p.asked_at, p.contested, p.model
     FROM devices d LEFT JOIN pending_links p ON p.device_id = d.id";

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let id: String = row.get(0)?;
    let secret = Zeroizing::new(row.get::<_, Vec<u8>>(5)?);
    let pending = if row.get::<_, bool>(6)? {
        Some(PendingRow {
            created_at: row.get(7)?,
            share: row.get(8)?,
            value: row.get(9)?,
            asked_at: row.get(10)?,
            contested: row.get(11)?,
            model: row.get(12)?,
        })
    } else {
        None
    };
    let pairing = pending
        .as_ref()
        .map_or(Pairing::Linked, |pending| pending.pairing(&secret, &id));
    Ok(Row {
        device: Device {
            id,
            name: row.get(1)?,
            created_at: row.get(2)?,
            last_seen: row.get(3)?,
            history_cursor: row.get(4)?,
            pairing,
        },
        secret,
        pending,
    })
}

/// A device just paired, with the secret its pairing link carries.
pub struct NewDevice {
    pub id: String,
    pub secret: Zeroizing<Vec<u8>>,
}

/// A phone's sync position against one Mac.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peer {
    pub mac_id: String,
    pub mac_profile: Option<String>,
    pub mac_cursor: i64,
    pub tombstone_cursor: i64,
    pub local_profile: Option<String>,
    pub local_cursor: i64,
    pub sent_tombstone_cursor: i64,
    pub last_sync: Option<i64>,
}

/// One page of tombstones past a cursor.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TombstonePage {
    pub tombstones: Vec<Tombstone>,
    pub cursor: i64,
    pub more: bool,
}

/// Which tombstones a page carries.
#[derive(Clone, Copy)]
pub(crate) enum Origins<'a> {
    Only(&'a str),
    Except(&'a str),
}

pub struct Sidecar {
    conn: Connection,
}

impl Sidecar {
    /// Opens or creates `<dir>/sync.sqlite`. `dir` must exist.
    pub fn open(dir: &Path) -> Result<Self, SidecarError> {
        let path = dir.join(crate::SIDECAR_FILE);
        create_private(&path)?;
        let conn = Connection::open(&path)?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Result<Self, SidecarError> {
        Self::init(Connection::open_in_memory()?)
    }

    /// Rows a table holds, for tests that check what is left behind.
    #[cfg(test)]
    pub(crate) fn rows(&self, table: &str) -> i64 {
        self.conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap_or(-1)
    }

    fn init(conn: Connection) -> Result<Self, SidecarError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(SidecarError::Newer);
        }
        // The Mac opens the file every few seconds; a current file is only read.
        if version < SCHEMA_VERSION {
            // One writer migrates; another opening at once waits, then finds
            // the columns there.
            let transaction = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
            transaction.execute_batch(SCHEMA)?;
            let present: HashSet<String> = transaction
                .prepare("SELECT name FROM pragma_table_info('pending_links')")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for (column, declaration) in PENDING_COLUMNS {
                if !present.contains(column) {
                    transaction.execute_batch(&format!(
                        "ALTER TABLE pending_links ADD COLUMN {column} {declaration}"
                    ))?;
                }
            }
            transaction.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
            transaction.commit()?;
        }
        // Read first: a file that has the tables is not written.
        let present: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN (?1, ?2, ?3)",
            LIBRARY_TABLES,
            |row| row.get(0),
        )?;
        if usize::try_from(present).ok() != Some(LIBRARY_TABLES.len()) {
            let transaction = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)?;
            transaction.execute_batch(LIBRARY_SCHEMA)?;
            transaction.commit()?;
        }
        Ok(Self { conn })
    }

    fn meta(&self, key: &str) -> Result<Option<String>, SidecarError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<(), SidecarError> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// This side's id, made once.
    pub fn mac_id(&self) -> Result<String, SidecarError> {
        if let Some(id) = self.meta("mac_id")? {
            return Ok(id);
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES ('mac_id', ?1)",
            [auth::new_id()?],
        )?;
        self.meta("mac_id")?
            .ok_or(SidecarError::Invalid("the Mac id was not kept"))
    }

    /// Sync is on unless the owner turned it off.
    pub fn enabled(&self) -> Result<bool, SidecarError> {
        Ok(self.meta("enabled")?.as_deref() != Some("0"))
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), SidecarError> {
        self.set_meta("enabled", if enabled { "1" } else { "0" })
    }

    /// Pairs a new device under a unique name, linked at once. Pairings a
    /// person makes go through [`Self::add_pending_device`].
    pub fn add_device(&self, name: &str, now: i64) -> Result<NewDevice, SidecarError> {
        self.insert_device(name, now)
    }

    /// Pairs a new device that counts as linked only once it asked with its
    /// code and the owner approved it, and is refused and removed if either
    /// takes longer than [`LINK_TTL_SECS`].
    pub fn add_pending_device(&self, name: &str, now: i64) -> Result<NewDevice, SidecarError> {
        let transaction = self.conn.unchecked_transaction()?;
        let device = self.insert_device(name, now)?;
        transaction.execute(
            "INSERT INTO pending_links(device_id, created_at) VALUES (?1, ?2)",
            params![device.id, now],
        )?;
        transaction.commit()?;
        Ok(device)
    }

    fn insert_device(&self, name: &str, now: i64) -> Result<NewDevice, SidecarError> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_DEVICE_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(SidecarError::Invalid(
                "a device name has 1 to 64 printable characters",
            ));
        }
        if self.devices()?.len() >= MAX_DEVICES {
            return Err(SidecarError::Invalid("16 devices are already paired"));
        }
        let id = auth::new_id()?;
        let secret = Zeroizing::new(auth::random_bytes::<SECRET_BYTES>()?.to_vec());
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO devices(id, name, secret, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, name, secret.as_slice(), now],
        )?;
        if added == 0 {
            return Err(SidecarError::Invalid(
                "a device with that name is already paired",
            ));
        }
        Ok(NewDevice { id, secret })
    }

    /// Every device with how far its pairing has come. A pairing past its
    /// time still lists until [`Self::purge_expired_links`] removes it.
    pub fn devices(&self) -> Result<Vec<Device>, SidecarError> {
        let mut statement = self
            .conn
            .prepare(&format!("{ROW_SELECT} ORDER BY d.created_at, d.id"))?;
        let devices = statement
            .query_map([], |row| read_row(row).map(|row| row.device))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(devices)
    }

    fn row(&self, id: &str) -> Result<Option<Row>, SidecarError> {
        Ok(self
            .conn
            .query_row(&format!("{ROW_SELECT} WHERE d.id = ?1"), [id], read_row)
            .optional()?)
    }

    pub fn has_devices(&self) -> Result<bool, SidecarError> {
        Ok(self
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM devices)", [], |row| row.get(0))?)
    }

    pub fn device_secret(&self, id: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SidecarError> {
        Ok(self
            .conn
            .query_row("SELECT secret FROM devices WHERE id = ?1", [id], |row| {
                row.get::<_, Vec<u8>>(0)
            })
            .optional()?
            .map(Zeroizing::new))
    }

    /// Removes a device by id or by name; returns how many went.
    pub fn revoke(&self, id_or_name: &str) -> Result<usize, SidecarError> {
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute(
            "DELETE FROM pending_links WHERE device_id IN
                 (SELECT id FROM devices WHERE id = ?1 OR name = ?1)",
            [id_or_name],
        )?;
        let removed = transaction.execute(
            "DELETE FROM devices WHERE id = ?1 OR name = ?1",
            [id_or_name],
        )?;
        forget_removed_devices(&transaction)?;
        transaction.commit()?;
        Ok(removed)
    }

    /// Where the pairing of device `id` stands at `now`. A pairing found
    /// expired is removed here, so it can never be used after.
    pub fn link_state(&self, id: &str, now: i64) -> Result<LinkState, SidecarError> {
        let Some(row) = self.row(id)? else {
            return Ok(LinkState::Gone);
        };
        let Some(pending) = row.pending else {
            return Ok(LinkState::Linked);
        };
        if now >= pending.expires_at() {
            self.revoke(id)?;
            return Ok(LinkState::Expired);
        }
        Ok(match row.device.pairing {
            Pairing::Asking(asking) => LinkState::Asking(asking),
            Pairing::Waiting { expires_at } => LinkState::Waiting { expires_at },
            Pairing::Linked => LinkState::Linked,
        })
    }

    /// A device that scanned its code asks to link with its random `share`
    /// (already checked by the caller). The first device to ask holds the
    /// request; another asking with the same code is refused, and the request
    /// is marked contested so the owner cannot approve it. Asking again with
    /// the same share answers the same value, so a lost reply is harmless.
    pub fn ask_to_link(
        &self,
        id: &str,
        share: &str,
        model: Option<&str>,
        now: i64,
    ) -> Result<AskOutcome, SidecarError> {
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let Some(pending) = self.row(id)?.and_then(|row| row.pending) else {
            return Ok(AskOutcome::NotWaiting);
        };
        if now >= pending.expires_at() {
            self.revoke_in(&transaction, id)?;
            transaction.commit()?;
            return Ok(AskOutcome::NotWaiting);
        }
        let expires_at = pending.expires_at();
        let outcome = match (pending.share.as_deref(), pending.value) {
            (Some(held), Some(value)) if held == share => AskOutcome::Asked { value, expires_at },
            (Some(_), _) => {
                transaction.execute(
                    "UPDATE pending_links SET contested = 1 WHERE device_id = ?1",
                    [id],
                )?;
                AskOutcome::Used
            }
            (None, _) => {
                let value = auth::b64(&auth::random_bytes::<{ auth::SHARE_BYTES }>()?);
                transaction.execute(
                    "UPDATE pending_links SET share = ?2, value = ?3, asked_at = ?4, model = ?5
                     WHERE device_id = ?1",
                    params![id, share, value, now, model],
                )?;
                AskOutcome::Asked {
                    value,
                    expires_at: now.saturating_add(LINK_TTL_SECS),
                }
            }
        };
        transaction.commit()?;
        Ok(outcome)
    }

    /// The key a device that asked to link signs with
    /// ([`auth::linked_secret`]); None when it has not asked.
    pub fn asking_secret(&self, id: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SidecarError> {
        let Some(row) = self.row(id)? else {
            return Ok(None);
        };
        Ok(match row.pending {
            Some(PendingRow {
                share: Some(share),
                value: Some(value),
                ..
            }) => Some(auth::linked_secret(&row.secret, id, &share, &value)),
            _ => None,
        })
    }

    /// The owner approves the device that asked: from now on it signs with
    /// its new key and syncs.
    pub fn approve(&self, id: &str, now: i64) -> Result<ApproveOutcome, SidecarError> {
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let Some(row) = self.row(id)? else {
            return Ok(ApproveOutcome::NotAsking);
        };
        let Some(pending) = row.pending else {
            return Ok(ApproveOutcome::NotAsking);
        };
        if now >= pending.expires_at() {
            self.revoke_in(&transaction, id)?;
            transaction.commit()?;
            return Ok(ApproveOutcome::NotAsking);
        }
        let (Some(share), Some(value)) = (pending.share, pending.value) else {
            return Ok(ApproveOutcome::NotAsking);
        };
        if pending.contested {
            return Ok(ApproveOutcome::Contested);
        }
        let key = auth::linked_secret(&row.secret, id, &share, &value);
        transaction.execute(
            "UPDATE devices SET secret = ?2 WHERE id = ?1",
            params![id, key.as_slice()],
        )?;
        transaction.execute("DELETE FROM pending_links WHERE device_id = ?1", [id])?;
        transaction.commit()?;
        Ok(ApproveOutcome::Approved)
    }

    fn revoke_in(&self, transaction: &Connection, id: &str) -> Result<(), SidecarError> {
        transaction.execute("DELETE FROM pending_links WHERE device_id = ?1", [id])?;
        transaction.execute("DELETE FROM devices WHERE id = ?1", [id])?;
        forget_removed_devices(transaction)?;
        Ok(())
    }

    /// Withdraws a code, or rejects a device that asked with it, before the
    /// owner approved it; true when one went. A linked device stays:
    /// removing it is [`Self::revoke`].
    pub fn cancel_link(&self, id: &str) -> Result<bool, SidecarError> {
        let transaction = self.conn.unchecked_transaction()?;
        let pending =
            transaction.execute("DELETE FROM pending_links WHERE device_id = ?1", [id])?;
        if pending > 0 {
            transaction.execute("DELETE FROM devices WHERE id = ?1", [id])?;
            forget_removed_devices(&transaction)?;
        }
        transaction.commit()?;
        Ok(pending > 0)
    }

    /// Removes every code left unused, and every request left unapproved,
    /// for [`LINK_TTL_SECS`]; returns how many went.
    pub fn purge_expired_links(&self, now: i64) -> Result<usize, SidecarError> {
        let cutoff = now.saturating_sub(LINK_TTL_SECS);
        // The hub asks every scan: a read answers when nothing is due.
        let due: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_links
                 WHERE COALESCE(asked_at, created_at) <= ?1)",
            [cutoff],
            |row| row.get(0),
        )?;
        if !due {
            return Ok(0);
        }
        let transaction = self.conn.unchecked_transaction()?;
        let removed = transaction.execute(
            "DELETE FROM devices WHERE id IN (SELECT device_id FROM pending_links
                 WHERE COALESCE(asked_at, created_at) <= ?1)",
            [cutoff],
        )?;
        transaction.execute(
            "DELETE FROM pending_links WHERE COALESCE(asked_at, created_at) <= ?1
                 OR device_id NOT IN (SELECT id FROM devices)",
            [cutoff],
        )?;
        forget_removed_devices(&transaction)?;
        transaction.commit()?;
        Ok(removed)
    }

    /// The careful mode for deletes ([`LibrarySettings::careful_deletes`]):
    /// off unless the owner turned it on.
    pub fn careful_deletes(&self) -> Result<bool, SidecarError> {
        Ok(self.meta("careful_deletes")?.as_deref() == Some("1"))
    }

    pub fn set_careful_deletes(&self, careful: bool) -> Result<(), SidecarError> {
        self.set_meta("careful_deletes", if careful { "1" } else { "0" })
    }

    /// Replaces device `id`'s open tabs; true when they changed.
    pub fn save_presence(
        &self,
        id: &str,
        kind: Option<&str>,
        presence: &Presence,
        now: i64,
    ) -> Result<bool, SidecarError> {
        let tabs = serde_json::to_string(&presence.tabs)
            .map_err(|_| SidecarError::Invalid("open tabs could not be kept"))?;
        let transaction = self.conn.unchecked_transaction()?;
        let held: Option<(Option<String>, String)> = transaction
            .query_row(
                "SELECT kind, tabs FROM presence WHERE device_id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        // A device that names no kind keeps the one it named before.
        let kind = kind
            .map(str::to_owned)
            .or_else(|| held.as_ref().and_then(|(kind, _)| kind.clone()));
        let changed = held.as_ref() != Some(&(kind.clone(), tabs.clone()));
        transaction.execute(
            "INSERT INTO presence(device_id, kind, updated_at, tabs)
             SELECT ?1, ?2, ?3, ?4 WHERE EXISTS(SELECT 1 FROM devices WHERE id = ?1)
             ON CONFLICT(device_id) DO UPDATE SET
                 kind = excluded.kind, updated_at = excluded.updated_at, tabs = excluded.tabs",
            params![id, kind, now, tabs],
        )?;
        transaction.commit()?;
        Ok(changed)
    }

    /// Every linked device but `except`, with the open tabs it last sent.
    pub fn linked_presence(&self, except: &str) -> Result<Vec<DeviceView>, SidecarError> {
        let mut statement = self.conn.prepare(
            "SELECT p.device_id, p.kind, p.tabs FROM presence p
             JOIN devices d ON d.id = p.device_id",
        )?;
        let mut held: HashMap<String, (Option<String>, String)> = statement
            .query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
            .collect::<rusqlite::Result<_>>()?;
        let mut views = Vec::new();
        for device in self.devices()? {
            if !device.linked() || device.id == except {
                continue;
            }
            let (kind, tabs) = held.remove(&device.id).unwrap_or_default();
            // A row that no longer reads as tabs shows none.
            let tabs: Vec<PresenceTab> = serde_json::from_str(&tabs).unwrap_or_default();
            views.push(DeviceView {
                id: device.id,
                name: device.name,
                kind: kind.unwrap_or_else(|| DEFAULT_KIND.to_owned()),
                last_seen: device.last_seen,
                tabs,
            });
        }
        Ok(views)
    }

    /// The answer kept for edit `op_id` from device `id`, if it was applied.
    pub fn applied_op(&self, id: &str, op_id: &str) -> Result<Option<Outcome>, SidecarError> {
        let outcome: Option<String> = self
            .conn
            .query_row(
                "SELECT outcome FROM applied_ops WHERE device_id = ?1 AND op_id = ?2",
                [id, op_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(outcome.as_deref().and_then(Outcome::parse))
    }

    /// Keeps the answer to an edit; the log keeps each device's newest
    /// [`MAX_APPLIED_OPS`], so a busy device never pushes out the answers
    /// another device has yet to hear.
    pub fn record_op(
        &self,
        id: &str,
        op_id: &str,
        outcome: Outcome,
        now: i64,
    ) -> Result<(), SidecarError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO applied_ops(device_id, op_id, outcome, applied_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![id, op_id, outcome.as_str(), now],
        )?;
        self.conn.execute(
            "DELETE FROM applied_ops WHERE device_id = ?1 AND rowid <= (
                 SELECT rowid FROM applied_ops WHERE device_id = ?1
                 ORDER BY rowid DESC LIMIT 1 OFFSET ?2
             )",
            params![id, MAX_APPLIED_OPS],
        )?;
        Ok(())
    }

    /// Keeps what a synced delete removed, for [`TRASH_KEEP_SECS`]; `by`
    /// names the device the delete came from. Returns the record's id.
    pub fn add_trash(&self, by: &str, removed: &Removed, now: i64) -> Result<i64, SidecarError> {
        let body = serde_json::to_string(removed)
            .map_err(|_| SidecarError::Invalid("a removed item could not be kept"))?;
        let transaction = self.conn.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO sync_trash(removed_at, device, body) VALUES (?1, ?2, ?3)",
            params![now, by, body],
        )?;
        let id = transaction.last_insert_rowid();
        transaction.execute(
            "DELETE FROM sync_trash WHERE id <= (
                 SELECT id FROM sync_trash ORDER BY id DESC LIMIT 1 OFFSET ?1
             )",
            [i64::try_from(MAX_TRASH_ENTRIES).unwrap_or(i64::MAX)],
        )?;
        transaction.commit()?;
        Ok(id)
    }

    /// The records of synced deletes younger than [`TRASH_KEEP_SECS`],
    /// newest first; older ones are removed here.
    pub fn trash(&self, now: i64) -> Result<Vec<TrashEntry>, SidecarError> {
        let cutoff = now.saturating_sub(TRASH_KEEP_SECS);
        // Read first: the hub asks at every exchange.
        let due: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_trash WHERE removed_at <= ?1)",
            [cutoff],
            |row| row.get(0),
        )?;
        if due {
            self.conn
                .execute("DELETE FROM sync_trash WHERE removed_at <= ?1", [cutoff])?;
        }
        let mut statement = self
            .conn
            .prepare("SELECT id, removed_at, device, body FROM sync_trash ORDER BY id DESC")?;
        let rows: Vec<(i64, i64, String, String)> = statement
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, removed_at, by, body)| {
                Some(TrashEntry {
                    id,
                    removed_at,
                    by,
                    removed: serde_json::from_str(&body).ok()?,
                })
            })
            .collect())
    }

    /// One record of a synced delete, if it is still kept.
    pub fn trash_entry(&self, id: i64, now: i64) -> Result<Option<TrashEntry>, SidecarError> {
        Ok(self.trash(now)?.into_iter().find(|entry| entry.id == id))
    }

    /// Puts `removed` in record `id` in place of what it held, as when a
    /// delete kept before it was made removed more or less than foreseen;
    /// true when the record is still there.
    pub fn replace_trash(&self, id: i64, removed: &Removed) -> Result<bool, SidecarError> {
        let body = serde_json::to_string(removed)
            .map_err(|_| SidecarError::Invalid("a removed item could not be kept"))?;
        Ok(self.conn.execute(
            "UPDATE sync_trash SET body = ?2 WHERE id = ?1",
            params![id, body],
        )? > 0)
    }

    /// Drops a record, as after it was put back; true when one went.
    pub fn remove_trash(&self, id: i64) -> Result<bool, SidecarError> {
        Ok(self
            .conn
            .execute("DELETE FROM sync_trash WHERE id = ?1", [id])?
            > 0)
    }

    /// Notes that a device synced and what it has taken in.
    pub fn record_contact(
        &self,
        id: &str,
        now: i64,
        history_cursor: Option<i64>,
    ) -> Result<(), SidecarError> {
        self.conn.execute(
            "UPDATE devices SET last_seen = ?2,
                 history_cursor = COALESCE(?3, history_cursor)
             WHERE id = ?1",
            params![id, now, history_cursor],
        )?;
        Ok(())
    }

    pub(crate) fn has_tombstone(&self, tombstone: &Tombstone) -> Result<bool, SidecarError> {
        let (kind, url, start, end, at) = columns(tombstone);
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tombstones
             WHERE kind = ?1 AND url = ?2 AND start_at = ?3 AND end_at = ?4 AND at = ?5)",
            params![kind, url, start, end, at],
            |row| row.get(0),
        )?)
    }

    /// Keeps a tombstone; false when the same one is already kept.
    pub(crate) fn add_tombstone(
        &self,
        origin: &str,
        tombstone: &Tombstone,
    ) -> Result<bool, SidecarError> {
        let (kind, url, start, end, at) = columns(tombstone);
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO tombstones(origin, kind, url, start_at, end_at, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![origin, kind, url, start, end, at],
        )?;
        if added > 0 {
            self.conn.execute(
                "DELETE FROM tombstones WHERE seq <= (
                     SELECT seq FROM tombstones ORDER BY seq DESC LIMIT 1 OFFSET ?1
                 )",
                [MAX_TOMBSTONES],
            )?;
        }
        Ok(added > 0)
    }

    /// Tombstones past `after`, in order, within the message bounds. The
    /// cursor passes rows of other origins too, so they are not read again.
    pub(crate) fn tombstones_after(
        &self,
        after: i64,
        origins: Origins<'_>,
    ) -> Result<TombstonePage, SidecarError> {
        let mut statement = self.conn.prepare(
            "SELECT seq, origin, kind, url, start_at, end_at, at
             FROM tombstones WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let limit = i64::try_from(crate::wire::MAX_TOMBSTONES_PER_MESSAGE * 4).unwrap_or(i64::MAX);
        let rows: Vec<(i64, String, Option<Tombstone>)> = statement
            .query_map(params![after, limit], |row| {
                Ok((row.get(0)?, row.get(1)?, from_columns(row)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let scanned_all = rows.len() < usize::try_from(limit).unwrap_or(usize::MAX);
        let mut page = TombstonePage {
            tombstones: Vec::new(),
            cursor: after,
            more: false,
        };
        let mut bytes = 0usize;
        for (seq, origin, tombstone) in rows {
            let wanted = match origins {
                Origins::Only(only) => origin == only,
                Origins::Except(except) => origin != except,
            };
            if let Some(tombstone) = tombstone.filter(|_| wanted) {
                let size = tombstone.wire_bytes();
                if page.tombstones.len() == crate::wire::MAX_TOMBSTONES_PER_MESSAGE
                    || bytes + size > crate::wire::TOMBSTONE_BYTES_BUDGET
                {
                    page.more = true;
                    return Ok(page);
                }
                bytes += size;
                page.tombstones.push(tombstone);
            }
            page.cursor = seq;
        }
        page.more = !scanned_all;
        Ok(page)
    }

    /// Every kept tombstone, for dropping incoming visits they cover.
    pub fn coverage(&self) -> Result<Coverage, SidecarError> {
        let mut statement = self
            .conn
            .prepare("SELECT seq, origin, kind, url, start_at, end_at, at FROM tombstones")?;
        let mut coverage = Coverage::default();
        let rows = statement.query_map([], from_columns)?;
        for tombstone in rows {
            if let Some(tombstone) = tombstone? {
                coverage.add(&tombstone);
            }
        }
        Ok(coverage)
    }

    pub fn peer(&self, mac_id: &str) -> Result<Peer, SidecarError> {
        let peer = self
            .conn
            .query_row(
                "SELECT mac_profile, mac_cursor, tombstone_cursor, local_profile,
                        local_cursor, sent_tombstone_cursor, last_sync
                 FROM peers WHERE mac_id = ?1",
                [mac_id],
                |row| {
                    Ok(Peer {
                        mac_id: mac_id.to_owned(),
                        mac_profile: row.get(0)?,
                        mac_cursor: row.get(1)?,
                        tombstone_cursor: row.get(2)?,
                        local_profile: row.get(3)?,
                        local_cursor: row.get(4)?,
                        sent_tombstone_cursor: row.get(5)?,
                        last_sync: row.get(6)?,
                    })
                },
            )
            .optional()?;
        Ok(peer.unwrap_or_else(|| Peer {
            mac_id: mac_id.to_owned(),
            ..Peer::default()
        }))
    }

    /// Whether this side has ever stored a sync position for `mac_id`.
    pub fn has_peer(&self, mac_id: &str) -> Result<bool, SidecarError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM peers WHERE mac_id = ?1)",
            [mac_id],
            |row| row.get(0),
        )?)
    }

    /// The sequence of the newest kept tombstone, or 0.
    pub(crate) fn last_tombstone_seq(&self) -> Result<i64, SidecarError> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM tombstones", [], |row| {
                row.get(0)
            })?)
    }

    /// Notes local `history.id`s an import made, so they are never sent back.
    pub(crate) fn add_echoes(&self, ids: &[i64]) -> Result<(), SidecarError> {
        let mut statement = self
            .conn
            .prepare_cached("INSERT OR IGNORE INTO echoes(id) VALUES (?1)")?;
        for id in ids {
            statement.execute([id])?;
        }
        Ok(())
    }

    /// Imported `history.id`s past `after`.
    pub(crate) fn echoes_after(&self, after: i64) -> Result<HashSet<i64>, SidecarError> {
        let mut statement = self.conn.prepare("SELECT id FROM echoes WHERE id > ?1")?;
        let ids = statement
            .query_map([after], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// Forgets imported ids at or before `through`; the cursor has passed
    /// them. With `None`, forgets them all.
    pub(crate) fn drop_echoes(&self, through: Option<i64>) -> Result<(), SidecarError> {
        self.conn
            .execute("DELETE FROM echoes WHERE ?1 IS NULL OR id <= ?1", [through])?;
        Ok(())
    }

    pub fn save_peer(&self, peer: &Peer) -> Result<(), SidecarError> {
        self.conn.execute(
            "INSERT INTO peers(mac_id, mac_profile, mac_cursor, tombstone_cursor,
                               local_profile, local_cursor, sent_tombstone_cursor, last_sync)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(mac_id) DO UPDATE SET
                 mac_profile = excluded.mac_profile,
                 mac_cursor = excluded.mac_cursor,
                 tombstone_cursor = excluded.tombstone_cursor,
                 local_profile = excluded.local_profile,
                 local_cursor = excluded.local_cursor,
                 sent_tombstone_cursor = excluded.sent_tombstone_cursor,
                 last_sync = excluded.last_sync",
            params![
                peer.mac_id,
                peer.mac_profile,
                peer.mac_cursor,
                peer.tombstone_cursor,
                peer.local_profile,
                peer.local_cursor,
                peer.sent_tombstone_cursor,
                peer.last_sync
            ],
        )?;
        Ok(())
    }
}

/// Drops the open tabs and the answered edits of devices that are gone.
fn forget_removed_devices(conn: &Connection) -> Result<(), SidecarError> {
    conn.execute_batch(
        "DELETE FROM presence WHERE device_id NOT IN (SELECT id FROM devices);
         DELETE FROM applied_ops WHERE device_id NOT IN (SELECT id FROM devices);",
    )?;
    Ok(())
}

fn columns(tombstone: &Tombstone) -> (&'static str, &str, i64, i64, i64) {
    match tombstone {
        Tombstone::ForgetUrl { url, at } => ("forget_url", url.as_str(), 0, 0, *at),
        Tombstone::ClearRange { start, end } => ("clear_range", "", *start, *end, 0),
    }
}

/// Reads the tombstone of a row laid out as `seq, origin, kind, url,
/// start_at, end_at, at`; an unknown kind reads as none.
fn from_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Tombstone>> {
    let kind: String = row.get(2)?;
    Ok(match kind.as_str() {
        "forget_url" => Some(Tombstone::ForgetUrl {
            url: row.get(3)?,
            at: row.get(6)?,
        }),
        "clear_range" => Some(Tombstone::ClearRange {
            start: row.get(4)?,
            end: row.get(5)?,
        }),
        _ => None,
    })
}

/// Creates the file owner-only before SQLite opens it, and narrows an
/// existing one.
fn create_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
    }
    Ok(())
}

/// The version 3 layout as the app shipped it, for migration tests.
#[cfg(test)]
pub(crate) const VERSION_3_SCHEMA: &str = "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;
                 CREATE TABLE devices (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE,
                     secret BLOB NOT NULL, created_at INTEGER NOT NULL, last_seen INTEGER,
                     history_cursor INTEGER NOT NULL DEFAULT 0) STRICT;
                 CREATE TABLE tombstones (seq INTEGER PRIMARY KEY AUTOINCREMENT,
                     origin TEXT NOT NULL, kind TEXT NOT NULL, url TEXT NOT NULL DEFAULT '',
                     start_at INTEGER NOT NULL DEFAULT 0, end_at INTEGER NOT NULL DEFAULT 0,
                     at INTEGER NOT NULL DEFAULT 0, UNIQUE (kind, url, start_at, end_at, at)) STRICT;
                 CREATE TABLE peers (mac_id TEXT PRIMARY KEY, mac_profile TEXT,
                     mac_cursor INTEGER NOT NULL DEFAULT 0, tombstone_cursor INTEGER NOT NULL DEFAULT 0,
                     local_profile TEXT, local_cursor INTEGER NOT NULL DEFAULT 0,
                     sent_tombstone_cursor INTEGER NOT NULL DEFAULT 0, last_sync INTEGER) STRICT;
                 CREATE TABLE echoes (id INTEGER PRIMARY KEY) STRICT;
                 CREATE TABLE pending_links (device_id TEXT PRIMARY KEY,
                     created_at INTEGER NOT NULL) STRICT;
                 PRAGMA user_version = 3;";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_4_file_gains_the_library_tables_and_stays_version_4() {
        let dir = tempfile::tempdir().unwrap();
        {
            let sidecar = Sidecar::open(dir.path()).unwrap();
            sidecar.add_device("iPhone", 1).unwrap();
            // As a build from before the library left it.
            sidecar
                .conn
                .execute_batch(
                    "DROP TABLE presence; DROP TABLE applied_ops; DROP TABLE sync_trash;",
                )
                .unwrap();
        }
        let sidecar = Sidecar::open(dir.path()).unwrap();
        let version: i64 = sidecar
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION, "an older build still opens it");
        for table in LIBRARY_TABLES {
            assert_eq!(sidecar.rows(table), 0, "{table}");
        }
        assert_eq!(sidecar.devices().unwrap().len(), 1);
        // A version 3 file gets them too.
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch(VERSION_3_SCHEMA).unwrap();
        let migrated = Sidecar::init(old).unwrap();
        assert_eq!(migrated.rows("sync_trash"), 0);
    }

    #[test]
    fn the_edit_log_and_the_records_of_deletes_are_bounded() {
        let sidecar = Sidecar::in_memory().unwrap();
        let phone = sidecar.add_device("iPhone", 1).unwrap().id;
        let pad = sidecar.add_device("iPad", 2).unwrap().id;
        sidecar
            .record_op(&pad, "pad-op", Outcome::Applied, 0)
            .unwrap();
        for n in 0..MAX_APPLIED_OPS + 5 {
            sidecar
                .record_op(&phone, &format!("op{n}"), Outcome::Applied, n)
                .unwrap();
        }
        assert_eq!(sidecar.rows("applied_ops"), MAX_APPLIED_OPS + 1);
        assert_eq!(
            sidecar.applied_op(&pad, "pad-op").unwrap(),
            Some(Outcome::Applied),
            "a busy device never pushes out another device's answers"
        );
        assert_eq!(
            sidecar.applied_op(&phone, "op0").unwrap(),
            None,
            "the oldest went"
        );
        assert_eq!(
            sidecar
                .applied_op(&phone, &format!("op{}", MAX_APPLIED_OPS + 4))
                .unwrap(),
            Some(Outcome::Applied)
        );
        let removed = Removed::Item {
            space: "s1".into(),
            space_name: "Work".into(),
            section: crate::library::Section::Pinned,
            item: crate::library::LibItem {
                id: "i1".into(),
                url: "https://a.example/".into(),
                title: "A".into(),
                folder: None,
            },
        };
        let entries = i64::try_from(MAX_TRASH_ENTRIES).unwrap() + 3;
        for _ in 0..entries {
            sidecar.add_trash("iPhone", &removed, 100).unwrap();
        }
        let kept = sidecar.trash(100).unwrap();
        assert_eq!(kept.len(), MAX_TRASH_ENTRIES);
        assert_eq!(kept[0].id, entries, "newest first");
        assert!(sidecar.remove_trash(entries).unwrap());
        assert!(!sidecar.remove_trash(entries).unwrap());
        assert!(!sidecar.careful_deletes().unwrap());
        sidecar.set_careful_deletes(true).unwrap();
        assert!(sidecar.careful_deletes().unwrap());
    }

    #[test]
    fn devices_pair_list_and_revoke() {
        let sidecar = Sidecar::in_memory().unwrap();
        assert!(!sidecar.has_devices().unwrap());
        let phone = sidecar.add_device("iphone", 10).unwrap();
        assert_eq!(phone.secret.len(), SECRET_BYTES);
        assert!(sidecar.add_device("iphone", 11).is_err(), "duplicate name");
        assert!(sidecar.add_device("", 11).is_err(), "empty name");
        assert!(sidecar.add_device("a\nb", 11).is_err(), "control character");
        let pad = sidecar.add_device("ipad", 12).unwrap();
        assert_eq!(
            sidecar
                .device_secret(&phone.id)
                .unwrap()
                .unwrap()
                .as_slice(),
            phone.secret.as_slice()
        );
        sidecar.record_contact(&pad.id, 50, Some(7)).unwrap();
        let listed = sidecar.devices().unwrap();
        assert_eq!(
            listed.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["iphone", "ipad"]
        );
        assert_eq!(listed[1].last_seen, Some(50));
        assert_eq!(listed[1].history_cursor, 7);
        assert_eq!(sidecar.revoke("iphone").unwrap(), 1);
        assert_eq!(sidecar.revoke(&pad.id).unwrap(), 1);
        assert!(sidecar.device_secret(&phone.id).unwrap().is_none());
        assert!(!sidecar.has_devices().unwrap());
    }

    fn share(byte: u8) -> String {
        auth::b64(&[byte; auth::SHARE_BYTES])
    }

    fn asking(state: LinkState) -> Asking {
        match state {
            LinkState::Asking(asking) => asking,
            other => panic!("not asking: {other:?}"),
        }
    }

    #[test]
    fn a_pairing_waits_for_its_device_then_for_the_owner() {
        let sidecar = Sidecar::in_memory().unwrap();
        let phone = sidecar.add_pending_device("iPhone", 1_000).unwrap();
        let expires_at = 1_000 + LINK_TTL_SECS;
        assert_eq!(
            sidecar.link_state(&phone.id, 1_000).unwrap(),
            LinkState::Waiting { expires_at }
        );
        assert!(!sidecar.devices().unwrap()[0].linked());
        assert!(sidecar.has_devices().unwrap(), "a waiting pairing listens");
        assert!(sidecar.asking_secret(&phone.id).unwrap().is_none());
        assert_eq!(
            sidecar.approve(&phone.id, 1_000).unwrap(),
            ApproveOutcome::NotAsking,
            "nothing to approve before the device asks"
        );

        // The device asks; its request waits ten minutes from now.
        let AskOutcome::Asked { value, expires_at } = sidecar
            .ask_to_link(&phone.id, &share(1), Some("iPhone"), 1_100)
            .unwrap()
        else {
            panic!("not asked");
        };
        assert_eq!(expires_at, 1_100 + LINK_TTL_SECS);
        let code = auth::pairing_code(&phone.secret, &phone.id, &share(1), &value);
        let state = asking(sidecar.link_state(&phone.id, 1_100).unwrap());
        assert_eq!(
            state,
            Asking {
                code: code.clone(),
                expires_at,
                contested: false,
                model: Some("iPhone".into())
            }
        );
        assert_eq!(
            sidecar.devices().unwrap()[0].pairing,
            Pairing::Asking(state)
        );
        // Asking again with the same share is the same request.
        assert_eq!(
            sidecar
                .ask_to_link(&phone.id, &share(1), None, 1_200)
                .unwrap(),
            AskOutcome::Asked {
                value: value.clone(),
                expires_at
            }
        );
        let key = auth::linked_secret(&phone.secret, &phone.id, &share(1), &value);
        assert_eq!(
            sidecar
                .asking_secret(&phone.id)
                .unwrap()
                .unwrap()
                .as_slice(),
            key.as_slice()
        );

        // Approved: the device signs with its new key and never expires.
        assert_eq!(
            sidecar.approve(&phone.id, 1_200).unwrap(),
            ApproveOutcome::Approved
        );
        assert_eq!(
            sidecar.link_state(&phone.id, expires_at + 1).unwrap(),
            LinkState::Linked
        );
        assert_eq!(
            sidecar
                .device_secret(&phone.id)
                .unwrap()
                .unwrap()
                .as_slice(),
            key.as_slice(),
            "the secret the code carried no longer signs"
        );
        assert!(sidecar.devices().unwrap()[0].linked());
        assert!(
            !sidecar.cancel_link(&phone.id).unwrap(),
            "a linked device stays"
        );
        assert_eq!(
            sidecar
                .ask_to_link(&phone.id, &share(1), None, 1_300)
                .unwrap(),
            AskOutcome::NotWaiting
        );
    }

    #[test]
    fn a_code_or_request_left_ten_minutes_goes() {
        let sidecar = Sidecar::in_memory().unwrap();
        let pad = sidecar.add_pending_device("iPad", 1_000).unwrap();
        let expires_at = 1_000 + LINK_TTL_SECS;
        assert_eq!(
            sidecar.link_state(&pad.id, expires_at - 1).unwrap(),
            LinkState::Waiting { expires_at }
        );
        assert_eq!(
            sidecar.link_state(&pad.id, expires_at).unwrap(),
            LinkState::Expired
        );
        assert!(sidecar.device_secret(&pad.id).unwrap().is_none(), "removed");
        assert_eq!(
            sidecar.link_state(&pad.id, expires_at).unwrap(),
            LinkState::Gone
        );
        // The name is free again; a request nobody approves goes the same way.
        let again = sidecar.add_pending_device("iPad", 2_000).unwrap();
        sidecar
            .ask_to_link(&again.id, &share(1), None, 2_500)
            .unwrap();
        let asked_until = 2_500 + LINK_TTL_SECS;
        assert!(matches!(
            sidecar.link_state(&again.id, asked_until - 1).unwrap(),
            LinkState::Asking(_)
        ));
        assert_eq!(
            sidecar.approve(&again.id, asked_until).unwrap(),
            ApproveOutcome::NotAsking
        );
        assert!(sidecar.device_secret(&again.id).unwrap().is_none());
        // A code past its time takes no request.
        let late = sidecar.add_pending_device("late", 3_000).unwrap();
        assert_eq!(
            sidecar
                .ask_to_link(&late.id, &share(1), None, 3_000 + LINK_TTL_SECS)
                .unwrap(),
            AskOutcome::NotWaiting
        );
        assert!(sidecar.device_secret(&late.id).unwrap().is_none());
    }

    #[test]
    fn a_second_device_asking_with_the_same_code_is_refused_and_blocks_approval() {
        let sidecar = Sidecar::in_memory().unwrap();
        let phone = sidecar.add_pending_device("iPhone", 1_000).unwrap();
        let pad = sidecar.add_pending_device("iPad", 1_000).unwrap();
        let AskOutcome::Asked {
            value: phone_value, ..
        } = sidecar
            .ask_to_link(&phone.id, &share(1), None, 1_010)
            .unwrap()
        else {
            panic!("not asked");
        };
        let AskOutcome::Asked {
            value: pad_value, ..
        } = sidecar
            .ask_to_link(&pad.id, &share(1), None, 1_020)
            .unwrap()
        else {
            panic!("not asked");
        };
        assert_ne!(phone_value, pad_value, "each request has its own value");
        let phone_code = asking(sidecar.link_state(&phone.id, 1_030).unwrap()).code;
        let pad_code = asking(sidecar.link_state(&pad.id, 1_030).unwrap()).code;
        assert_ne!(
            phone_code, pad_code,
            "two waiting devices never share a code"
        );

        // Someone else uses the iPhone's code: refused, and it cannot be approved.
        assert_eq!(
            sidecar
                .ask_to_link(&phone.id, &share(9), None, 1_040)
                .unwrap(),
            AskOutcome::Used
        );
        assert!(asking(sidecar.link_state(&phone.id, 1_050).unwrap()).contested);
        assert_eq!(
            sidecar.approve(&phone.id, 1_050).unwrap(),
            ApproveOutcome::Contested
        );
        // The iPad is untouched; rejecting the iPhone removes it at once.
        assert_eq!(
            sidecar.approve(&pad.id, 1_050).unwrap(),
            ApproveOutcome::Approved
        );
        assert!(sidecar.cancel_link(&phone.id).unwrap());
        assert_eq!(
            sidecar.link_state(&phone.id, 1_050).unwrap(),
            LinkState::Gone
        );
        assert_eq!(
            sidecar.link_state(&pad.id, 1_050).unwrap(),
            LinkState::Linked
        );
    }

    #[test]
    fn devices_linked_in_version_3_stay_linked_with_their_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::SIDECAR_FILE);
        let secret = [5u8; SECRET_BYTES];
        {
            // The version 3 layout as the app shipped it, with one linked
            // device and one code still waiting.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(VERSION_3_SCHEMA).unwrap();
            conn.execute(
                "INSERT INTO devices(id, name, secret, created_at, last_seen, history_cursor)
                 VALUES ('linked-id', 'iPhone', ?1, 10, 50, 7)",
                [secret.as_slice()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO devices(id, name, secret, created_at) VALUES ('waiting-id', 'iPad', ?1, 100)",
                [[6u8; SECRET_BYTES].as_slice()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO pending_links(device_id, created_at) VALUES ('waiting-id', 100)",
                [],
            )
            .unwrap();
        }
        let sidecar = Sidecar::open(dir.path()).unwrap();
        let version: i64 = sidecar
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(
            sidecar.link_state("linked-id", 1_000_000).unwrap(),
            LinkState::Linked,
            "a device linked before approval existed counts as approved"
        );
        assert_eq!(
            sidecar
                .device_secret("linked-id")
                .unwrap()
                .unwrap()
                .as_slice(),
            secret.as_slice(),
            "its secret is untouched, so it signs as before"
        );
        let listed = sidecar.devices().unwrap();
        assert!(listed[0].linked() && listed[0].last_seen == Some(50));
        assert_eq!(listed[0].history_cursor, 7);
        assert_eq!(
            sidecar.link_state("waiting-id", 200).unwrap(),
            LinkState::Waiting {
                expires_at: 100 + LINK_TTL_SECS
            }
        );
        assert!(matches!(
            sidecar
                .ask_to_link("waiting-id", &share(1), None, 200)
                .unwrap(),
            AskOutcome::Asked { .. }
        ));
        drop(sidecar);
        // Opening again migrates nothing twice.
        Sidecar::open(dir.path()).unwrap();
    }

    #[test]
    fn cancel_purge_and_revoke_leave_no_pending_rows() {
        let sidecar = Sidecar::in_memory().unwrap();
        let pending = |sidecar: &Sidecar| -> i64 {
            sidecar
                .conn
                .query_row("SELECT COUNT(*) FROM pending_links", [], |row| row.get(0))
                .unwrap()
        };
        let cancelled = sidecar.add_pending_device("one", 100).unwrap();
        assert!(sidecar.cancel_link(&cancelled.id).unwrap());
        assert!(sidecar.device_secret(&cancelled.id).unwrap().is_none());
        assert!(!sidecar.cancel_link(&cancelled.id).unwrap());

        let old = sidecar.add_pending_device("old", 100).unwrap();
        let fresh = sidecar
            .add_pending_device("fresh", 100 + LINK_TTL_SECS)
            .unwrap();
        let linked = sidecar.add_device("linked", 0).unwrap();
        // Made as long ago as "old", but asked since: its own ten minutes run.
        let asked = sidecar.add_pending_device("asked", 100).unwrap();
        sidecar
            .ask_to_link(&asked.id, &share(1), None, 100 + LINK_TTL_SECS - 1)
            .unwrap();
        assert_eq!(sidecar.purge_expired_links(100 + LINK_TTL_SECS).unwrap(), 1);
        assert!(sidecar.device_secret(&old.id).unwrap().is_none());
        assert!(sidecar.device_secret(&fresh.id).unwrap().is_some());
        assert!(sidecar.device_secret(&asked.id).unwrap().is_some());
        assert!(sidecar.device_secret(&linked.id).unwrap().is_some());
        assert_eq!(pending(&sidecar), 2);
        assert_eq!(
            sidecar
                .purge_expired_links(100 + 2 * LINK_TTL_SECS)
                .unwrap(),
            2,
            "both past their own ten minutes"
        );
        sidecar.add_pending_device("fresh", 1_000).unwrap();

        assert_eq!(sidecar.revoke("fresh").unwrap(), 1);
        assert_eq!(pending(&sidecar), 0);
        assert!(
            sidecar.add_pending_device("", 1).is_err(),
            "names are checked as for any device"
        );
        assert_eq!(pending(&sidecar), 0, "a refused pairing leaves no row");
    }

    #[test]
    fn devices_paired_before_pending_links_existed_stay_linked() {
        let dir = tempfile::tempdir().unwrap();
        let first = Sidecar::open(dir.path()).unwrap();
        let phone = first.add_pending_device("iphone", 10).unwrap();
        // Back to the version 2 layout, which had no pending pairings.
        first
            .conn
            .execute_batch("DROP TABLE pending_links; PRAGMA user_version = 2;")
            .unwrap();
        drop(first);
        let again = Sidecar::open(dir.path()).unwrap();
        assert_eq!(
            again
                .link_state(&phone.id, 10 + LINK_TTL_SECS * 10)
                .unwrap(),
            LinkState::Linked
        );
        assert!(again.devices().unwrap()[0].linked());
        again.add_pending_device("ipad", 20).unwrap();
    }

    #[test]
    fn mac_id_and_switch_persist() {
        let dir = tempfile::tempdir().unwrap();
        let first = Sidecar::open(dir.path()).unwrap();
        let id = first.mac_id().unwrap();
        assert!(first.enabled().unwrap());
        first.set_enabled(false).unwrap();
        drop(first);
        let again = Sidecar::open(dir.path()).unwrap();
        assert_eq!(again.mac_id().unwrap(), id);
        assert!(!again.enabled().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(crate::SIDECAR_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn tombstone_pages_skip_other_origins_and_advance() {
        let sidecar = Sidecar::in_memory().unwrap();
        let forget = |n: i64| Tombstone::ForgetUrl {
            url: format!("https://{n}.example/"),
            at: n,
        };
        assert!(sidecar.add_tombstone("phone", &forget(1)).unwrap());
        assert!(
            !sidecar.add_tombstone("pad", &forget(1)).unwrap(),
            "same tombstone"
        );
        assert!(sidecar.add_tombstone("pad", &forget(2)).unwrap());
        assert!(sidecar
            .add_tombstone("phone", &Tombstone::ClearRange { start: 1, end: 9 })
            .unwrap());
        let for_pad = sidecar.tombstones_after(0, Origins::Except("pad")).unwrap();
        assert_eq!(
            for_pad.tombstones,
            vec![forget(1), Tombstone::ClearRange { start: 1, end: 9 }]
        );
        // An ignored duplicate may still use a sequence number, so the last
        // row's number is read rather than assumed.
        let last: i64 = sidecar
            .conn
            .query_row("SELECT MAX(seq) FROM tombstones", [], |row| row.get(0))
            .unwrap();
        assert_eq!(for_pad.cursor, last);
        assert!(!for_pad.more);
        let for_phone = sidecar
            .tombstones_after(0, Origins::Except("phone"))
            .unwrap();
        assert_eq!(for_phone.tombstones, vec![forget(2)]);
        assert_eq!(for_phone.cursor, last, "cursor passes skipped rows");
        let none = sidecar
            .tombstones_after(last, Origins::Only("phone"))
            .unwrap();
        assert!(none.tombstones.is_empty());
        assert_eq!(none.cursor, last);
        assert!(sidecar.has_tombstone(&forget(2)).unwrap());
        assert!(!sidecar.has_tombstone(&forget(3)).unwrap());
    }

    #[test]
    fn peers_round_trip() {
        let sidecar = Sidecar::in_memory().unwrap();
        let mut peer = sidecar.peer("mac").unwrap();
        assert_eq!(peer.mac_cursor, 0);
        peer.mac_cursor = 9;
        peer.mac_profile = Some("p".into());
        peer.local_cursor = 4;
        sidecar.save_peer(&peer).unwrap();
        assert_eq!(sidecar.peer("mac").unwrap(), peer);
    }
}
