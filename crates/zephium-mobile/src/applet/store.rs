//! One applet's local data: the change log, the blobs, the small local
//! values and the sync state, in one SQLite file (WAL, `synchronous=FULL`,
//! full fsync) beside one folder of blob files, all under the applet's folder
//! in Application Support.
//!
//! The rules that keep notes safe, each tested below:
//! - an append is committed and synced to disk before it returns, so before
//!   the page's promise resolves;
//! - an entry is never deleted or changed in what it says: the database
//!   itself refuses (triggers); only removing the applet takes its folder;
//! - an entry made here is marked sent only for the ids the server's signed
//!   answer says it holds; anything else leaves it to be sent again; one the
//!   server refuses as malformed is kept, marked refused and skipped, so it
//!   never blocks the entries after it;
//! - pulled entries and the cursor they move to are kept in one transaction,
//!   and a cursor or sync state that does not read is read as "from the
//!   start", which only fetches entries again (kept once, by id);
//! - a blob file is written, synced and renamed into place before its row
//!   exists, and is checked against its hash when read.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use super::registry::AppletPaths;
use super::wire::{self, Entry};
use super::{is_sha256_hex, sha256_hex};
use crate::files;

/// Largest payload, as JSON text; lara-delat's `MAX_PAYLOAD_BYTES`.
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;
/// Largest blob; lara-delat's `MAX_BLOB_BYTES`.
pub const MAX_BLOB_BYTES: usize = 32 * 1024 * 1024;
/// Local values: key and value sizes and how many.
pub const MAX_KEY_BYTES: usize = 256;
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
pub const MAX_KEYS: i64 = 1024;
/// Most entries one read of the log returns.
pub const MAX_SINCE_LIMIT: usize = 500;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS entries (
    ord INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    device TEXT NOT NULL,
    seq INTEGER NOT NULL,
    time INTEGER NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    mine INTEGER NOT NULL CHECK (mine IN (0, 1)),
    sent INTEGER NOT NULL CHECK (sent IN (0, 1)),
    refused INTEGER NOT NULL DEFAULT 0 CHECK (refused IN (0, 1))
);
CREATE INDEX IF NOT EXISTS entries_unsent ON entries (ord) WHERE sent = 0;
CREATE TRIGGER IF NOT EXISTS entries_are_never_deleted BEFORE DELETE ON entries
BEGIN SELECT RAISE(ABORT, 'entries are never deleted'); END;
CREATE TRIGGER IF NOT EXISTS entries_keep_their_words BEFORE UPDATE OF id, time, kind, payload, mine ON entries
BEGIN SELECT RAISE(ABORT, 'entries keep what they say'); END;
CREATE TRIGGER IF NOT EXISTS sent_entries_stay_sent BEFORE UPDATE OF sent, device, seq ON entries
WHEN OLD.sent = 1
BEGIN SELECT RAISE(ABORT, 'a sent entry is not changed'); END;
CREATE TABLE IF NOT EXISTS blobs (
    hash TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    mine INTEGER NOT NULL CHECK (mine IN (0, 1)),
    sent INTEGER NOT NULL CHECK (sent IN (0, 1))
);
CREATE TRIGGER IF NOT EXISTS blobs_are_never_deleted BEFORE DELETE ON blobs
BEGIN SELECT RAISE(ABORT, 'blobs are never deleted'); END;
CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

const CURSOR: &str = "cursor";
const LAST_SYNC: &str = "last_sync_ms";
const LAST_ERROR: &str = "last_error";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the applet's notes could not be read or written: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("the applet's files could not be read or written: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Refused(String),
}

fn refused(text: impl Into<String>) -> StoreError {
    StoreError::Refused(text.into())
}

/// An entry as the page reads it back.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalEntry {
    /// The local order number: grows by one per entry kept here, never reused.
    pub order: i64,
    pub entry: Entry,
    /// Made on this device.
    pub mine: bool,
    /// The server holds it.
    pub sent: bool,
}

/// What an append kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appended {
    pub order: i64,
    pub id: String,
    pub device: String,
    pub seq: u64,
    pub time: u64,
}

/// One read of the log.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub entries: Vec<LocalEntry>,
    /// The order number to read after next time.
    pub last: i64,
    pub more: bool,
}

/// What the page and Settings see of the sync state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub pending_entries: u64,
    /// Of those, entries the server refused; kept here, not sent again
    /// until a new pairing, a new applet version or a sync asked for.
    pub refused_entries: u64,
    pub pending_blobs: u64,
    /// Epoch milliseconds of the last round that finished.
    pub last_sync_ms: Option<u64>,
    pub last_error: Option<String>,
    /// The cursor of the last pull that finished.
    pub cursor: String,
}

pub struct Store {
    conn: Connection,
    blobs: PathBuf,
}

impl Store {
    /// Opens or makes the applet's data. The folders are private to the app.
    pub fn open(paths: &AppletPaths) -> Result<Self, StoreError> {
        files::create_private_dir(paths.root())?;
        files::create_private_dir(&paths.blobs())?;
        let conn = Connection::open(paths.database())?;
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(refused("the applet's notes cannot use a write-ahead log"));
        }
        conn.execute_batch(
            "PRAGMA synchronous = FULL; PRAGMA fullfsync = ON; PRAGMA checkpoint_fullfsync = ON; \
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn,
            blobs: paths.blobs(),
        })
    }

    /// Keeps one entry made on this device and returns once it is on disk.
    /// `id` is the page's own id for it, if it gave one: an id kept already
    /// returns that entry and keeps nothing new.
    pub fn append(
        &mut self,
        device: &str,
        now_ms: u64,
        kind: &str,
        payload: &Value,
        id: Option<&str>,
    ) -> Result<Appended, StoreError> {
        if !wire::is_kind(kind) {
            return Err(refused(
                "kind must be 1 to 64 of a-z, 0-9, ., _ and -, starting with a letter",
            ));
        }
        let text = serde_json::to_string(payload).map_err(|e| refused(e.to_string()))?;
        if text.len() > MAX_PAYLOAD_BYTES {
            return Err(refused("payload is larger than 256 KB"));
        }
        if let Some(id) = id {
            if !wire::is_uuid(id) {
                return Err(refused("id must be a lower-case uuid"));
            }
        }
        let tx = self.conn.transaction()?;
        if let Some(id) = id {
            let had = tx
                .query_row(
                    "SELECT ord, id, device, seq, time FROM entries WHERE id = ?1",
                    [id],
                    appended_of,
                )
                .optional()?;
            if let Some(had) = had {
                return Ok(had);
            }
        }
        let id = id.map_or_else(wire::new_uuid, str::to_owned);
        let seq: u64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM entries WHERE device = ?1",
            [device],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO entries (id, device, seq, time, kind, payload, mine, sent) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 0)",
            params![id, device, seq, now_ms, kind, text],
        )?;
        let order = tx.last_insert_rowid();
        tx.commit()?;
        Ok(Appended {
            order,
            id,
            device: device.to_owned(),
            seq,
            time: now_ms,
        })
    }

    /// Entries after local order `after`, oldest first: at most `limit` and
    /// about `max_bytes` of payload, and always at least one when any.
    pub fn since(&self, after: i64, limit: usize, max_bytes: usize) -> Result<Page, StoreError> {
        let limit = limit.clamp(1, MAX_SINCE_LIMIT);
        let mut statement = self.conn.prepare(
            "SELECT ord, id, device, seq, time, kind, payload, mine, sent FROM entries WHERE ord > ?1 ORDER BY ord LIMIT ?2",
        )?;
        let mut rows = statement.query(params![after, (limit + 1) as i64])?;
        let mut entries = Vec::new();
        let mut bytes = 0usize;
        let mut more = false;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(6)?;
            if entries.len() == limit || (!entries.is_empty() && bytes + payload.len() > max_bytes)
            {
                more = true;
                break;
            }
            bytes += payload.len();
            entries.push(LocalEntry {
                order: row.get(0)?,
                entry: Entry {
                    id: row.get(1)?,
                    device: row.get(2)?,
                    seq: row.get(3)?,
                    time: row.get(4)?,
                    kind: row.get(5)?,
                    payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                },
                mine: row.get(7)?,
                sent: row.get(8)?,
            });
        }
        let last = entries.last().map_or(after, |e| e.order);
        Ok(Page {
            entries,
            last,
            more,
        })
    }

    /// This device's entries under `device` the server does not hold yet,
    /// oldest first: at most `limit` and about `max_bytes` of payload, at
    /// least one. Entries of another pairing's device wait for [`Self::repair`],
    /// so they never fill a batch that then sends nothing.
    pub fn unsent(
        &self,
        device: &str,
        limit: usize,
        max_bytes: usize,
    ) -> Result<Vec<Entry>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, device, seq, time, kind, payload FROM entries WHERE sent = 0 AND mine = 1 AND refused = 0 AND device = ?1 ORDER BY ord LIMIT ?2",
        )?;
        let mut rows = statement.query(params![device, limit as i64])?;
        let mut out = Vec::new();
        let mut bytes = 0usize;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(5)?;
            if !out.is_empty() && bytes + payload.len() > max_bytes {
                break;
            }
            bytes += payload.len();
            out.push(Entry {
                id: row.get(0)?,
                device: row.get(1)?,
                seq: row.get(2)?,
                time: row.get(3)?,
                kind: row.get(4)?,
                payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
            });
        }
        Ok(out)
    }

    /// Marks sent those of this device's entries whose ids the server said
    /// it holds. Returns how many changed.
    pub fn mark_sent(&mut self, ids: &[String]) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let mut changed = 0;
        {
            let mut statement =
                tx.prepare("UPDATE entries SET sent = 1 WHERE id = ?1 AND mine = 1 AND sent = 0")?;
            for id in ids {
                changed += statement.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Marks one of this device's unsent entries as refused by the server:
    /// kept, readable, counted as pending, and not sent again until a new
    /// pairing, a new version of the applet, or a sync the person asks for
    /// ([`Self::retry_refused`]).
    pub fn mark_refused(&mut self, id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE entries SET refused = 1 WHERE id = ?1 AND mine = 1 AND sent = 0",
            [id],
        )?;
        Ok(())
    }

    /// Entries the server refused go into the next round again: the server
    /// may read them now (an update taught it a newer kind). Returns how many.
    pub fn retry_refused(&mut self) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "UPDATE entries SET refused = 0 WHERE refused = 1 AND sent = 0 AND mine = 1",
            [],
        )?)
    }

    /// Whether an entry made here waits under a device id other than
    /// `device`: a pairing changed and [`Self::repair`] did not run (the app
    /// ended between the two, or the repair failed).
    pub fn needs_repair(&self, device: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE sent = 0 AND mine = 1 AND device != ?1)",
            [device],
            |row| row.get(0),
        )?)
    }

    /// Forgets the pull cursor: the next pull reads from the start, and
    /// entries kept already are skipped by id.
    pub fn forget_cursor(&mut self) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM state WHERE key = ?1", [CURSOR])?;
        Ok(())
    }

    /// Keeps entries pulled from the server (an id kept already is skipped)
    /// and moves the cursor, in one transaction. Returns how many are new.
    pub fn take_pulled(&mut self, entries: &[Entry], cursor: &str) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let mut added = 0;
        {
            let mut statement = tx.prepare(
                "INSERT OR IGNORE INTO entries (id, device, seq, time, kind, payload, mine, sent) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 1)",
            )?;
            for e in entries {
                let payload =
                    serde_json::to_string(&e.payload).map_err(|e| refused(e.to_string()))?;
                added +=
                    statement.execute(params![e.id, e.device, e.seq, e.time, e.kind, payload])?;
            }
        }
        set_state(&tx, CURSOR, cursor)?;
        tx.commit()?;
        Ok(added)
    }

    /// The cursor of the last pull that finished; "" (the start) when none
    /// was kept or it does not read.
    pub fn cursor(&self) -> String {
        get_state(&self.conn, CURSOR)
            .ok()
            .flatten()
            .filter(|c| wire::is_cursor_text(c))
            .unwrap_or_default()
    }

    /// The pairing changed to `device`: this device's unsent entries are
    /// written again under the new device id with new seq numbers, after
    /// any it has, so the new pairing can send them; the cursor starts over.
    /// Sent entries keep their old device id.
    pub fn repair(&mut self, device: &str) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let mut seq: u64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM entries WHERE device = ?1 AND sent = 1",
            [device],
            |row| row.get(0),
        )?;
        let unsent: Vec<i64> = {
            let mut statement =
                tx.prepare("SELECT ord FROM entries WHERE sent = 0 AND mine = 1 ORDER BY ord")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        {
            let mut statement =
                tx.prepare("UPDATE entries SET device = ?1, seq = ?2, refused = 0 WHERE ord = ?3")?;
            for ord in &unsent {
                seq += 1;
                statement.execute(params![device, seq, ord])?;
            }
        }
        tx.execute("DELETE FROM state WHERE key = ?1", [CURSOR])?;
        tx.commit()?;
        Ok(unsent.len())
    }

    /// Keeps a blob made on this device; returns its hash once the file and
    /// its row are on disk. A blob kept already is not written again.
    pub fn put_blob(&mut self, bytes: &[u8]) -> Result<String, StoreError> {
        let hash = sha256_hex(bytes);
        self.keep_blob(&hash, bytes, true)?;
        Ok(hash)
    }

    /// Keeps a blob fetched from the server, checked against its name.
    pub fn take_pulled_blob(&mut self, hash: &str, bytes: &[u8]) -> Result<(), StoreError> {
        if sha256_hex(bytes) != hash {
            return Err(refused("the server's blob does not match its hash"));
        }
        self.keep_blob(hash, bytes, false)
    }

    fn keep_blob(&mut self, hash: &str, bytes: &[u8], mine: bool) -> Result<(), StoreError> {
        if bytes.len() > MAX_BLOB_BYTES {
            return Err(refused("a blob may be at most 32 MB"));
        }
        let path = self.blobs.join(hash);
        if self.blob_file(hash)?.is_none() {
            write_synced(&self.blobs, &path, bytes)?;
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO blobs (hash, size, mine, sent) VALUES (?1, ?2, ?3, ?4)",
            params![hash, bytes.len() as i64, mine, !mine],
        )?;
        Ok(())
    }

    /// The bytes of blob `hash` when they are here and match it.
    pub fn get_blob(&self, hash: &str) -> Result<Option<Vec<u8>>, StoreError> {
        if !is_sha256_hex(hash) {
            return Err(refused("a blob is named by 64 lower-case hex digits"));
        }
        self.blob_file(hash)
    }

    fn blob_file(&self, hash: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let file = match fs::File::open(self.blobs.join(hash)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BLOB_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Ok((bytes.len() <= MAX_BLOB_BYTES && sha256_hex(&bytes) == hash).then_some(bytes))
    }

    /// This device's blobs the server does not hold yet.
    pub fn unsent_blobs(&self, limit: usize) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT hash FROM blobs WHERE mine = 1 AND sent = 0 ORDER BY rowid LIMIT ?1",
        )?;
        let rows = statement.query_map([limit as i64], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn mark_blob_sent(&mut self, hash: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE blobs SET sent = 1 WHERE hash = ?1 AND mine = 1",
            [hash],
        )?;
        Ok(())
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<Value>, StoreError> {
        check_key(key)?;
        let text: Option<String> = self
            .conn
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
    }

    pub fn kv_set(&mut self, key: &str, value: &Value) -> Result<(), StoreError> {
        check_key(key)?;
        let text = serde_json::to_string(value).map_err(|e| refused(e.to_string()))?;
        if text.len() > MAX_VALUE_BYTES {
            return Err(refused("a value may be at most 64 KB"));
        }
        let tx = self.conn.transaction()?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM kv WHERE key != ?1", [key], |row| {
            row.get(0)
        })?;
        if count >= MAX_KEYS {
            return Err(refused("at most 1024 values may be kept"));
        }
        tx.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, text],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Whether a value was there.
    pub fn kv_delete(&mut self, key: &str) -> Result<bool, StoreError> {
        check_key(key)?;
        Ok(self.conn.execute("DELETE FROM kv WHERE key = ?1", [key])? > 0)
    }

    pub fn status(&self) -> Result<Status, StoreError> {
        let pending_entries: u64 = self.conn.query_row(
            "SELECT COUNT(*) FROM entries WHERE sent = 0 AND mine = 1",
            [],
            |row| row.get(0),
        )?;
        let refused_entries: u64 = self.conn.query_row(
            "SELECT COUNT(*) FROM entries WHERE sent = 0 AND mine = 1 AND refused = 1",
            [],
            |row| row.get(0),
        )?;
        let pending_blobs: u64 = self.conn.query_row(
            "SELECT COUNT(*) FROM blobs WHERE sent = 0 AND mine = 1",
            [],
            |row| row.get(0),
        )?;
        let last_sync_ms = get_state(&self.conn, LAST_SYNC)
            .ok()
            .flatten()
            .and_then(|t| t.parse().ok());
        let last_error = get_state(&self.conn, LAST_ERROR).ok().flatten();
        Ok(Status {
            pending_entries,
            refused_entries,
            pending_blobs,
            last_sync_ms,
            last_error,
            cursor: self.cursor(),
        })
    }

    /// Records how a round ended: its time when it finished, or why not.
    pub fn record_round(&mut self, outcome: Result<u64, &str>) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        match outcome {
            Ok(at) => {
                set_state(&tx, LAST_SYNC, &at.to_string())?;
                tx.execute("DELETE FROM state WHERE key = ?1", [LAST_ERROR])?;
            }
            Err(error) => set_state(&tx, LAST_ERROR, error)?,
        }
        tx.commit()?;
        Ok(())
    }
}

fn appended_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Appended> {
    Ok(Appended {
        order: row.get(0)?,
        id: row.get(1)?,
        device: row.get(2)?,
        seq: row.get(3)?,
        time: row.get(4)?,
    })
}

fn check_key(key: &str) -> Result<(), StoreError> {
    if key.is_empty() || key.len() > MAX_KEY_BYTES {
        return Err(refused("a key is 1 to 256 bytes"));
    }
    Ok(())
}

fn get_state(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM state WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .optional()
}

fn set_state(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO state (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Writes `bytes` to `path` so a reader sees the whole file or none: a
/// synced temporary file renamed into place, then the folder synced.
fn write_synced(dir: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".tmp-{}", wire::new_uuid()));
    let temporary = PathBuf::from(temporary);
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::applet::registry::Registry;
    use serde_json::json;

    pub(crate) fn open(dir: &Path) -> (AppletPaths, Store) {
        let paths = Registry::new(dir).paths("lara").unwrap();
        let store = Store::open(&paths).unwrap();
        (paths, store)
    }

    #[test]
    fn the_log_is_wal_with_full_sync() {
        let dir = tempfile::tempdir().unwrap();
        let (_, store) = open(dir.path());
        let mode: String = store
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        let sync: i64 = store
            .conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        let full: i64 = store
            .conn
            .query_row("PRAGMA fullfsync", [], |r| r.get(0))
            .unwrap();
        assert_eq!((mode.as_str(), sync, full), ("wal", 2, 1));
    }

    #[test]
    fn an_append_is_on_disk_when_it_returns() {
        let dir = tempfile::tempdir().unwrap();
        let (paths, mut store) = open(dir.path());
        let kept = store
            .append("dev", 7, "note.text", &json!({"t": "x"}), None)
            .unwrap();
        assert_eq!((kept.order, kept.seq, kept.time), (1, 1, 7));
        assert!(wire::is_uuid(&kept.id));
        // Another connection, as after a crash: the entry is there.
        let other = Connection::open(paths.database()).unwrap();
        let count: i64 = other
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        std::mem::forget(store);
        let reopened = Store::open(&paths).unwrap();
        let page = reopened.since(0, 10, usize::MAX).unwrap();
        assert_eq!(page.entries[0].entry.payload, json!({"t": "x"}));
        assert_eq!(reopened.status().unwrap().pending_entries, 1);
    }

    #[test]
    fn appends_number_in_order_and_an_id_is_kept_once() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let a = store.append("dev", 1, "a", &json!(1), Some(id)).unwrap();
        let again = store.append("dev", 2, "b", &json!(2), Some(id)).unwrap();
        assert_eq!(a, again);
        let b = store.append("dev", 3, "b", &json!(2), None).unwrap();
        assert_eq!((b.order, b.seq), (2, 2));
        let page = store.since(1, 10, usize::MAX).unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!((page.last, page.more), (2, false));
    }

    #[test]
    fn appends_out_of_bounds_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        let big = json!("x".repeat(MAX_PAYLOAD_BYTES));
        let cases: [(&str, Value, Option<&str>, &str); 4] = [
            ("Bad Kind", json!(1), None, "kind"),
            ("", json!(1), None, "kind"),
            ("a", big, None, "256 KB"),
            ("a", json!(1), Some("NOT-A-UUID"), "uuid"),
        ];
        for (kind, payload, id, want) in cases {
            let error = store.append("dev", 1, kind, &payload, id).unwrap_err();
            assert!(error.to_string().contains(want), "{error}");
        }
        assert_eq!(store.status().unwrap().pending_entries, 0);
    }

    #[test]
    fn the_database_refuses_to_delete_or_rewrite_an_entry() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        store.append("dev", 1, "a", &json!(1), None).unwrap();
        for sql in [
            "DELETE FROM entries",
            "UPDATE entries SET payload = '2'",
            "UPDATE entries SET kind = 'b'",
            "UPDATE entries SET mine = 0",
        ] {
            assert!(store.conn.execute(sql, []).is_err(), "{sql}");
        }
        let id = store.unsent("dev", 10, usize::MAX).unwrap()[0].id.clone();
        store.mark_sent(std::slice::from_ref(&id)).unwrap();
        assert!(store
            .conn
            .execute("UPDATE entries SET sent = 0", [])
            .is_err());
        assert!(store
            .conn
            .execute("UPDATE entries SET device = 'x'", [])
            .is_err());
        store.put_blob(b"b").unwrap();
        assert!(store.conn.execute("DELETE FROM blobs", []).is_err());
        assert_eq!(store.since(0, 10, usize::MAX).unwrap().entries.len(), 1);
    }

    #[test]
    fn only_ids_the_server_holds_are_marked_sent() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        let a = store.append("dev", 1, "a", &json!(1), None).unwrap();
        let b = store.append("dev", 2, "a", &json!(2), None).unwrap();
        let foreign = "0f8fad5b-d9cb-469f-a165-70867728950e".to_owned();
        assert_eq!(store.mark_sent(&[a.id.clone(), foreign]).unwrap(), 1);
        let unsent = store.unsent("dev", 10, usize::MAX).unwrap();
        assert_eq!(unsent.len(), 1);
        assert_eq!(unsent[0].id, b.id);
    }

    #[test]
    fn pulled_entries_and_their_cursor_are_kept_together() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        let mine = store.append("dev", 1, "a", &json!(1), None).unwrap();
        let remote = Entry {
            id: "0f8fad5b-d9cb-469f-a165-70867728950e".into(),
            device: "other".into(),
            seq: 4,
            time: 9,
            kind: "b".into(),
            payload: json!({"x": [1, 2]}),
        };
        let echo = Entry {
            id: mine.id.clone(),
            device: "dev".into(),
            seq: 1,
            time: 1,
            kind: "a".into(),
            payload: json!(1),
        };
        assert_eq!(
            store.take_pulled(&[remote.clone(), echo], "1.2").unwrap(),
            1
        );
        assert_eq!(store.cursor(), "1.2");
        let page = store.since(0, 10, usize::MAX).unwrap();
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[1].entry, remote);
        assert!(!page.entries[1].mine && page.entries[1].sent);
        // This device's own entry is still to be sent: the echo did not mark it.
        assert_eq!(store.status().unwrap().pending_entries, 1);
    }

    #[test]
    fn a_broken_sync_state_reads_as_the_start_and_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (paths, mut store) = open(dir.path());
        store.append("dev", 1, "a", &json!(1), None).unwrap();
        store.conn.execute("INSERT INTO state (key, value) VALUES ('cursor', 'gar bage'), ('last_sync_ms', 'x')", []).unwrap();
        let status = store.status().unwrap();
        assert_eq!((status.cursor.as_str(), status.last_sync_ms), ("", None));
        // Even the whole state table gone: the log is untouched.
        store.conn.execute_batch("DROP TABLE state").unwrap();
        drop(store);
        let store = Store::open(&paths).unwrap();
        assert_eq!(store.status().unwrap().pending_entries, 1);
        assert_eq!(store.cursor(), "");
    }

    #[test]
    fn a_new_pairing_takes_over_unsent_entries() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        let a = store.append("old", 1, "a", &json!(1), None).unwrap();
        store.append("old", 2, "a", &json!(2), None).unwrap();
        store.append("old", 3, "a", &json!(3), None).unwrap();
        store.mark_sent(std::slice::from_ref(&a.id)).unwrap();
        store.take_pulled(&[], "1.5").unwrap();
        assert_eq!(store.repair("new").unwrap(), 2);
        let unsent = store.unsent("new", 10, usize::MAX).unwrap();
        assert_eq!(
            unsent
                .iter()
                .map(|e| (e.device.as_str(), e.seq))
                .collect::<Vec<_>>(),
            [("new", 1), ("new", 2)]
        );
        assert_eq!(store.cursor(), "");
        let next = store.append("new", 4, "a", &json!(4), None).unwrap();
        assert_eq!(next.seq, 3);
        assert_eq!(store.since(0, 10, usize::MAX).unwrap().entries.len(), 4);
    }

    #[test]
    fn entries_of_an_older_pairing_wait_and_are_seen_as_needing_repair() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        for n in 0..3 {
            store.append("old", n, "a", &json!(n), None).unwrap();
        }
        let mine = store.append("new", 9, "a", &json!(9), None).unwrap();
        // Only the pairing's own device's entries are offered, so the older
        // ones never fill a batch that then sends nothing.
        let unsent = store.unsent("new", 2, usize::MAX).unwrap();
        assert_eq!(unsent.len(), 1);
        assert_eq!(unsent[0].id, mine.id);
        assert!(store.needs_repair("new").unwrap());
        assert_eq!(store.repair("new").unwrap(), 4);
        assert!(!store.needs_repair("new").unwrap());
        assert_eq!(store.unsent("new", 10, usize::MAX).unwrap().len(), 4);
    }

    #[test]
    fn refused_entries_go_again_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        let a = store.append("dev", 1, "a", &json!(1), None).unwrap();
        store.mark_refused(&a.id).unwrap();
        assert!(store.unsent("dev", 10, usize::MAX).unwrap().is_empty());
        assert_eq!(store.status().unwrap().refused_entries, 1);
        assert_eq!(store.retry_refused().unwrap(), 1);
        assert_eq!(store.unsent("dev", 10, usize::MAX).unwrap().len(), 1);
        assert_eq!(store.status().unwrap().refused_entries, 0);
    }

    #[test]
    fn a_forgotten_cursor_reads_from_the_start_and_keeps_entries() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        store.append("dev", 1, "a", &json!(1), None).unwrap();
        store.take_pulled(&[], "1.7").unwrap();
        store.forget_cursor().unwrap();
        assert_eq!(store.cursor(), "");
        assert_eq!(store.status().unwrap().pending_entries, 1);
    }

    #[test]
    fn reads_are_bounded_and_go_on_where_they_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        for n in 0..5 {
            store
                .append("dev", n, "a", &json!("x".repeat(100)), None)
                .unwrap();
        }
        let page = store.since(0, 2, usize::MAX).unwrap();
        assert_eq!((page.entries.len(), page.last, page.more), (2, 2, true));
        let page = store.since(page.last, 10, 250).unwrap();
        assert_eq!((page.entries.len(), page.last, page.more), (2, 4, true));
        let page = store.since(page.last, 10, 1).unwrap();
        assert_eq!((page.entries.len(), page.last, page.more), (1, 5, false));
        assert_eq!(store.unsent("dev", 10, 1).unwrap().len(), 1);
    }

    #[test]
    fn blobs_are_kept_by_hash_and_checked_when_read() {
        let dir = tempfile::tempdir().unwrap();
        let (paths, mut store) = open(dir.path());
        let hash = store.put_blob(b"picture").unwrap();
        assert_eq!(hash, sha256_hex(b"picture"));
        assert_eq!(store.put_blob(b"picture").unwrap(), hash);
        assert_eq!(
            store.get_blob(&hash).unwrap().as_deref(),
            Some(&b"picture"[..])
        );
        assert_eq!(store.unsent_blobs(10).unwrap(), std::slice::from_ref(&hash));
        assert_eq!(store.status().unwrap().pending_blobs, 1);
        // No temporary file is left; a damaged file is not served.
        let names: Vec<_> = fs::read_dir(paths.blobs())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from(&hash)]);
        fs::write(paths.blobs().join(&hash), b"damaged").unwrap();
        assert_eq!(store.get_blob(&hash).unwrap(), None);
        assert!(store.get_blob("nope").is_err());
        let other = sha256_hex(b"other");
        assert!(store.take_pulled_blob(&other, b"not it").is_err());
        store.take_pulled_blob(&other, b"other").unwrap();
        assert_eq!(store.unsent_blobs(10).unwrap(), std::slice::from_ref(&hash));
        store.mark_blob_sent(&hash).unwrap();
        assert!(store.unsent_blobs(10).unwrap().is_empty());
        assert!(store.put_blob(&vec![0; MAX_BLOB_BYTES + 1]).is_err());
    }

    #[test]
    fn local_values_are_small_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        assert_eq!(store.kv_get("k").unwrap(), None);
        store.kv_set("k", &json!({"a": 1})).unwrap();
        store.kv_set("k", &json!(2)).unwrap();
        assert_eq!(store.kv_get("k").unwrap(), Some(json!(2)));
        assert!(store.kv_delete("k").unwrap());
        assert!(!store.kv_delete("k").unwrap());
        assert!(store.kv_set("", &json!(1)).is_err());
        assert!(store
            .kv_set(&"k".repeat(MAX_KEY_BYTES + 1), &json!(1))
            .is_err());
        assert!(store
            .kv_set("k", &json!("x".repeat(MAX_VALUE_BYTES)))
            .is_err());
        for n in 0..MAX_KEYS {
            store.kv_set(&n.to_string(), &json!(n)).unwrap();
        }
        assert!(store.kv_set("one more", &json!(1)).is_err());
        store.kv_set("0", &json!("replaced")).unwrap();
    }

    #[test]
    fn a_round_records_its_time_or_its_error() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut store) = open(dir.path());
        store.record_round(Err("offline")).unwrap();
        assert_eq!(
            store.status().unwrap().last_error.as_deref(),
            Some("offline")
        );
        store.record_round(Ok(42)).unwrap();
        let status = store.status().unwrap();
        assert_eq!((status.last_sync_ms, status.last_error), (Some(42), None));
    }
}
