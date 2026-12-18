//! What the Mac does with one authenticated request, apart from networking.
//!
//! Each device's export cursor is a Mac `history.id`. Visits imported from
//! one phone get new ids, so they pass every other device's cursor and reach
//! it on its next sync. The device states its cursor in each request, so a
//! reply lost on the way is simply sent again.

use std::collections::HashSet;

use zephium_core::ports::store::{SessionLoad, Store};
use zephium_core::session::{PersistedKind, SessionState};

use crate::history::{self, ProfileError};
use crate::library::{
    Library, LibraryHost, LibrarySettings, Op, OpResult, Outcome, TrashEntry, LIBRARY_BYTES_BUDGET,
    MAX_TRASH_IN_DOCUMENT, TRASH_BYTES_BUDGET,
};
use crate::presence::{DeviceView, Presence, MAC_KIND};
use crate::sidecar::{Origins, Sidecar, SidecarError};
use crate::wire::{
    Hello, MacSession, MacSpace, MacTab, StateRequest, StateResponse, SyncRequest, SyncResponse,
    WireError, FEATURE_STATE, MAX_SESSION_TABS, MAX_TITLE_BYTES, MAX_URL_BYTES, WIRE_VERSION,
};

/// The body of the 503 reply the Mac sends while its owner has sync off.
pub const SYNC_OFF_BODY: &[u8] = br#"{"error":"sync_off"}"#;
/// The body of the signed 409 reply to a device asking with a code another
/// device already asked with.
pub const CODE_USED_BODY: &[u8] = br#"{"error":"code_used"}"#;

#[derive(Debug, thiserror::Error)]
pub enum HubError {
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error("the request names another device")]
    WrongDevice,
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error("the store refused the change")]
    Store,
    #[error(transparent)]
    Sidecar(#[from] SidecarError),
    #[error("the saved session cannot be read now")]
    Session,
    #[error("the library cannot be read or changed now")]
    Library,
}

impl HubError {
    /// The HTTP status this error answers with.
    pub fn status(&self) -> u16 {
        match self {
            Self::Wire(WireError::TooLarge) => 413,
            Self::Wire(_) | Self::WrongDevice => 400,
            Self::Profile(_) | Self::Store | Self::Session | Self::Library => 503,
            Self::Sidecar(_) => 500,
        }
    }
}

/// The Mac's greeting. `library`: this Mac answers [`STATE_PATH`](crate::wire::STATE_PATH).
pub fn hello(store: &dyn Store, sidecar: &Sidecar, library: bool) -> Result<Hello, HubError> {
    Ok(Hello {
        wire: WIRE_VERSION,
        mac_id: sidecar.mac_id()?,
        profile: history::primary_profile(store)
            .ok()
            .map(|profile| profile.to_string()),
        features: if library {
            vec![FEATURE_STATE.to_owned()]
        } else {
            Vec::new()
        },
    })
}

/// What one state exchange answered, and whether it changed anything the
/// Mac shows (the library, or another device's open tabs).
#[derive(Debug)]
pub struct StateExchange {
    pub response: StateResponse,
    pub changed: bool,
}

/// One library and presence exchange with linked device `device_id`, whose
/// signature the caller checked. Edits apply in the order sent; one this
/// device sent before is answered from the log and not applied again.
pub fn handle_state(
    host: &dyn LibraryHost,
    sidecar: &Sidecar,
    device_id: &str,
    request: StateRequest,
    now: i64,
) -> Result<StateExchange, HubError> {
    request.validate()?;
    if request.device_id != device_id {
        return Err(HubError::WrongDevice);
    }
    let Some(sender) = sidecar
        .devices()?
        .into_iter()
        .find(|device| device.id == device_id && device.linked())
    else {
        return Err(HubError::WrongDevice);
    };
    let mut changed = false;
    let mut results = Vec::with_capacity(request.ops.len());
    for queued in &request.ops {
        let outcome = match sidecar.applied_op(device_id, &queued.id)? {
            Some(outcome) => outcome,
            None => {
                let outcome = apply_op(host, sidecar, &sender.name, &queued.op, now)?;
                sidecar.record_op(device_id, &queued.id, outcome, now)?;
                changed |= outcome == Outcome::Applied;
                outcome
            }
        };
        results.push(OpResult {
            id: queued.id.clone(),
            outcome,
        });
    }
    if let Some(presence) = &request.presence {
        changed |= sidecar.save_presence(device_id, request.kind.as_deref(), presence, now)?;
    }
    sidecar.record_contact(device_id, now, None)?;

    let view = host.read().map_err(|_| HubError::Library)?;
    let library = Library {
        spaces: view.spaces,
        settings: LibrarySettings {
            careful_deletes: sidecar.careful_deletes()?,
        },
        trash: document_trash(sidecar.trash(now)?),
    }
    .shareable();
    if !library.is_valid() {
        return Err(HubError::Library);
    }
    let version = library_version(&library)?;
    let library = (request.have.as_deref() != Some(version.as_str())).then_some(library);
    let mut devices = vec![DeviceView {
        id: sidecar.mac_id()?,
        name: view
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(crate::sidecar::MAX_DEVICE_NAME_CHARS)
            .collect(),
        kind: MAC_KIND.to_owned(),
        last_seen: Some(now),
        tabs: Presence::bounded(view.tabs).tabs,
    }];
    devices.extend(sidecar.linked_presence(device_id)?);
    if changed {
        host.devices_changed();
    }
    Ok(StateExchange {
        response: StateResponse {
            wire: WIRE_VERSION,
            version,
            library,
            results,
            devices,
        },
        changed,
    })
}

/// Applies one edit: the shared setting and the record of synced deletes
/// are the sidecar's, everything else the host's. What a synced delete
/// removed is kept, named by the device it came from.
fn apply_op(
    host: &dyn LibraryHost,
    sidecar: &Sidecar,
    by: &str,
    op: &Op,
    now: i64,
) -> Result<Outcome, HubError> {
    let careful = sidecar.careful_deletes()?;
    match op {
        Op::SetCarefulDeletes { careful: wanted } => {
            if *wanted == careful {
                return Ok(Outcome::Unchanged);
            }
            sidecar.set_careful_deletes(*wanted)?;
            Ok(Outcome::Applied)
        }
        Op::TrashRestore { entry } => restore(host, sidecar, *entry, careful, now),
        Op::SpaceDelete { .. } | Op::ItemRemove { .. } => {
            remove_kept(host, sidecar, by, op, careful, now)
        }
        _ => {
            let applied = host.apply(op, careful).map_err(|_| HubError::Library)?;
            if let Some(removed) = &applied.removed {
                sidecar.add_trash(by, removed, now)?;
            }
            Ok(applied.outcome)
        }
    }
}

/// A device's delete, kept before the browser makes it: a crash between the
/// two then leaves a record of a delete that may not have happened (putting
/// back what is still there changes nothing), never a delete that spread with
/// no record. Once the browser answered, the record is made true to what went,
/// or dropped when nothing went.
fn remove_kept(
    host: &dyn LibraryHost,
    sidecar: &Sidecar,
    by: &str,
    op: &Op,
    careful: bool,
    now: i64,
) -> Result<Outcome, HubError> {
    let foreseen = host.preview(op, careful).map_err(|_| HubError::Library)?;
    let kept = match &foreseen.removed {
        Some(removed) => Some(sidecar.add_trash(by, removed, now)?),
        None => None,
    };
    let applied = match host.apply(op, careful) {
        Ok(applied) => applied,
        Err(_) => {
            // The host answers an error only for an edit it did not make.
            if let Some(id) = kept {
                sidecar.remove_trash(id)?;
            }
            return Err(HubError::Library);
        }
    };
    let went = applied
        .removed
        .as_ref()
        .filter(|_| applied.outcome == Outcome::Applied);
    match (kept, went) {
        (Some(id), Some(removed)) => {
            if foreseen.removed.as_ref() != Some(removed) {
                sidecar.replace_trash(id, removed)?;
            }
        }
        (None, Some(removed)) => {
            sidecar.add_trash(by, removed, now)?;
        }
        (Some(id), None) => {
            sidecar.remove_trash(id)?;
        }
        (None, None) => {}
    }
    Ok(applied.outcome)
}

/// Puts back what record `entry` holds, then drops the record. A record
/// that is gone or older than its time is refused.
fn restore(
    host: &dyn LibraryHost,
    sidecar: &Sidecar,
    entry: i64,
    careful: bool,
    now: i64,
) -> Result<Outcome, HubError> {
    let Some(record) = sidecar.trash_entry(entry, now)? else {
        return Ok(Outcome::Refused);
    };
    let mut outcome = Outcome::Unchanged;
    for op in record.removed.restore_ops() {
        let applied = host.apply(&op, careful).map_err(|_| HubError::Library)?;
        if applied.outcome == Outcome::Applied {
            outcome = Outcome::Applied;
        }
    }
    sidecar.remove_trash(entry)?;
    Ok(outcome)
}

/// Puts back what record `entry` of a synced delete holds, as a device's
/// [`Op::TrashRestore`] does; the Mac's own Settings ask through this.
pub fn restore_trash(
    host: &dyn LibraryHost,
    sidecar: &Sidecar,
    entry: i64,
    now: i64,
) -> Result<Outcome, HubError> {
    let careful = sidecar.careful_deletes()?;
    restore(host, sidecar, entry, careful, now)
}

/// The newest records that fit one document.
fn document_trash(entries: Vec<TrashEntry>) -> Vec<TrashEntry> {
    let mut bytes = 0usize;
    entries
        .into_iter()
        .take(MAX_TRASH_IN_DOCUMENT)
        .take_while(|entry| {
            bytes += serde_json::to_vec(entry).map_or(usize::MAX / 2, |body| body.len());
            bytes <= TRASH_BYTES_BUDGET
        })
        .collect()
}

/// The library's version: a digest of its content, so the same document
/// always has the same version and nothing has to count changes.
pub fn library_version(library: &Library) -> Result<String, HubError> {
    let body = crate::wire::encode(library)?;
    if body.len() > LIBRARY_BYTES_BUDGET {
        return Err(HubError::Library);
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &body);
    Ok(crate::auth::b64(&digest.as_ref()[..16]))
}

/// One sync exchange with `device_id`, whose signature the caller checked.
pub fn handle_sync(
    store: &dyn Store,
    sidecar: &Sidecar,
    device_id: &str,
    request: SyncRequest,
    now: i64,
) -> Result<SyncResponse, HubError> {
    request.validate()?;
    if request.device_id != device_id {
        return Err(HubError::WrongDevice);
    }
    let profile = history::primary_profile(store)?;
    let profile_text = profile.to_string();

    // Deletions first, so visits in the same request they cover stay out.
    // None may reach past the clock skew into the future.
    let latest = now + crate::auth::MAX_CLOCK_SKEW_SECS;
    let tombstones = request
        .tombstones
        .into_iter()
        .filter_map(|tombstone| tombstone.clamped(latest));
    for tombstone in tombstones {
        if sidecar.has_tombstone(&tombstone)? {
            continue;
        }
        if !history::apply_tombstone(store, profile, &tombstone) {
            return Err(HubError::Store);
        }
        sidecar.add_tombstone(device_id, &tombstone)?;
    }
    let coverage = sidecar.coverage()?;
    // The sender already has what it sent; it gets new ids here all the same.
    let sent: HashSet<(String, i64)> = request
        .visits
        .iter()
        .map(|visit| (visit.url.clone(), visit.visited_at))
        .collect();
    history::import(store, profile, request.visits, &coverage).ok_or(HubError::Store)?;

    // A cursor read against another profile means nothing here.
    let cursor = if request.mac_profile.as_deref() == Some(profile_text.as_str()) {
        request.mac_cursor
    } else {
        0
    };
    let mut export = history::export_after(store, profile, cursor, Some(now), &HashSet::new())
        .map_err(|_| HubError::Store)?;
    export
        .visits
        .retain(|visit| !sent.contains(&(visit.url.clone(), visit.visited_at)));
    let tombstones =
        sidecar.tombstones_after(request.tombstone_cursor, Origins::Except(device_id))?;
    sidecar.record_contact(device_id, now, Some(cursor))?;
    Ok(SyncResponse {
        wire: WIRE_VERSION,
        profile: profile_text,
        visits: export.visits,
        tombstones: tombstones.tombstones,
        mac_cursor: export.cursor,
        tombstone_cursor: tombstones.cursor,
        more: export.more || tombstones.more,
    })
}

/// The Mac's saved session for the sync profile. Reading it flushes pending
/// session writes and re-reads the authoritative snapshot, so callers run it
/// only when a person asks, never on every sync.
pub fn mac_session(store: &dyn Store) -> Result<MacSession, HubError> {
    let profile = history::primary_profile(store)?;
    let state = match store.load_session() {
        SessionLoad::Loaded { state, .. }
        | SessionLoad::LoadedWithDegradedProfiles { state, .. } => state,
        SessionLoad::Absent => {
            return Ok(MacSession {
                wire: WIRE_VERSION,
                spaces: Vec::new(),
            })
        }
        SessionLoad::RecoveryRequired { .. } | SessionLoad::Failed => {
            return Err(HubError::Session)
        }
    };
    Ok(session_view(&state, profile))
}

fn session_view(state: &SessionState, profile: zephium_core::ids::ProfileId) -> MacSession {
    use zephium_core::item::{Placement, SpaceSection};
    let mut spaces = Vec::new();
    let mut tabs = 0usize;
    for space in state.spaces.iter().filter(|space| space.profile == profile) {
        let mut view = MacSpace {
            id: space.id.to_string(),
            name: clip(&space.name, MAX_TITLE_BYTES),
            favorites: Vec::new(),
            pinned: Vec::new(),
            today: Vec::new(),
        };
        // Items are in depth-first order and a folder's children share its
        // placement, so this keeps sidebar order with folders flattened.
        for item in &state.items {
            let PersistedKind::Tab { url, title, .. } = &item.kind else {
                continue;
            };
            if url.len() > MAX_URL_BYTES
                || !zephium_core::navigation::is_allowed_str(url)
                || tabs == MAX_SESSION_TABS
            {
                continue;
            }
            let list = match item.placement {
                Placement::Favorites { space: id } if id == space.id => &mut view.favorites,
                Placement::Space {
                    space: id,
                    section: SpaceSection::Pinned,
                } if id == space.id => &mut view.pinned,
                Placement::Space {
                    space: id,
                    section: SpaceSection::Today,
                } if id == space.id => &mut view.today,
                _ => continue,
            };
            tabs += 1;
            list.push(MacTab {
                url: url.clone(),
                title: clip(title, MAX_TITLE_BYTES),
            });
        }
        spaces.push(view);
    }
    MacSession {
        wire: WIRE_VERSION,
        spaces,
    }
}

fn clip(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::{id, library};
    use crate::library::{OpenTab, QueuedOp, Removed, Section, MAX_OPS_PER_MESSAGE};
    use crate::presence::PresenceTab;
    use crate::test_support::MemoryHost;

    const NOW: i64 = 1_800_000_000;

    struct Fixture {
        host: MemoryHost,
        mac: Sidecar,
        phone: String,
        pad: String,
    }

    fn fixture() -> Fixture {
        let mac = Sidecar::in_memory().unwrap();
        let phone = mac.add_device("iPhone", 1).unwrap().id;
        let pad = mac.add_device("iPad", 2).unwrap().id;
        let open = vec![OpenTab {
            space: id(1),
            item: crate::library::LibItem {
                id: id(31),
                url: "https://open.example/".into(),
                title: "Open".into(),
                folder: None,
            },
        }];
        Fixture {
            host: MemoryHost::new(library(), open),
            mac,
            phone,
            pad,
        }
    }

    fn request(device: &str, have: Option<String>, ops: Vec<QueuedOp>) -> StateRequest {
        StateRequest {
            wire: WIRE_VERSION,
            device_id: device.to_owned(),
            have,
            ops,
            presence: None,
            kind: None,
        }
    }

    fn queued(n: u32, op: Op) -> QueuedOp {
        QueuedOp { id: id(n), op }
    }

    fn exchange(fx: &Fixture, device: &str, request: StateRequest) -> StateResponse {
        handle_state(&fx.host, &fx.mac, device, request, NOW)
            .unwrap()
            .response
    }

    fn outcomes(response: &StateResponse) -> Vec<Outcome> {
        response
            .results
            .iter()
            .map(|result| result.outcome)
            .collect()
    }

    fn remove(n: u32, url: &str) -> Op {
        Op::ItemRemove {
            id: id(n),
            expect_url: url.into(),
        }
    }

    fn tab(url: &str) -> PresenceTab {
        PresenceTab {
            url: url.into(),
            title: "T".into(),
            space: None,
            active: false,
        }
    }

    #[test]
    fn edits_apply_in_the_order_sent_and_a_resent_edit_is_not_applied_again() {
        let fx = fixture();
        let ops = vec![
            queued(
                900,
                Op::SpaceCreate {
                    id: id(3),
                    name: "Play".into(),
                    look: Default::default(),
                    before: None,
                },
            ),
            queued(
                901,
                Op::ItemAdd {
                    id: id(40),
                    space: id(3),
                    section: Section::Essentials,
                    url: "https://game.example/".into(),
                    title: "Game".into(),
                    before: None,
                    folder: None,
                },
            ),
        ];
        let response = exchange(&fx, &fx.phone, request(&fx.phone, None, ops.clone()));
        assert_eq!(outcomes(&response), [Outcome::Applied, Outcome::Applied]);
        let lib = fx.host.library();
        assert_eq!(
            lib.spaces[2].essentials[0].url, "https://game.example/",
            "added to the new space"
        );
        assert_eq!(response.library.unwrap().spaces, lib.spaces);

        // The reply was lost; the phone sends the same edits again. The Mac
        // meanwhile deleted the space: nothing comes back.
        fx.host.state.lock().unwrap().0.spaces.remove(2);
        let again = exchange(&fx, &fx.phone, request(&fx.phone, None, ops));
        assert_eq!(
            outcomes(&again),
            [Outcome::Applied, Outcome::Applied],
            "answered from the log"
        );
        assert_eq!(fx.host.library(), library());
    }

    #[test]
    fn an_unchanged_version_sends_no_document() {
        let fx = fixture();
        let first = exchange(&fx, &fx.phone, request(&fx.phone, None, vec![]));
        assert!(first.library.is_some());
        let second = exchange(
            &fx,
            &fx.phone,
            request(&fx.phone, Some(first.version.clone()), vec![]),
        );
        assert_eq!(second.version, first.version);
        assert_eq!(second.library, None);
        // A change on the Mac makes a new version and sends the document.
        fx.host.state.lock().unwrap().0.spaces[0].name = "Office".into();
        let third = exchange(
            &fx,
            &fx.phone,
            request(&fx.phone, Some(first.version.clone()), vec![]),
        );
        assert_ne!(third.version, first.version);
        assert_eq!(third.library.unwrap().spaces[0].name, "Office");
    }

    #[test]
    fn a_synced_delete_is_recorded_and_restorable() {
        let fx = fixture();
        let response = exchange(
            &fx,
            &fx.phone,
            request(
                &fx.phone,
                None,
                vec![queued(900, remove(11, "https://mail.example/"))],
            ),
        );
        assert_eq!(outcomes(&response), [Outcome::Applied]);
        assert_eq!(
            fx.host.library().spaces[0].essentials.len(),
            1,
            "gone on the Mac"
        );
        assert!(
            fx.host.open().iter().all(|tab| tab.item.id != id(11)),
            "not kept open"
        );
        let trash = response.library.unwrap().trash;
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].by, "iPhone");
        assert!(matches!(
            &trash[0].removed,
            Removed::Item { item, section: Section::Essentials, .. } if item.id == id(11)
        ));
        assert_eq!(fx.mac.trash(NOW).unwrap(), trash);

        // Another device puts it back.
        let restore = Op::TrashRestore { entry: trash[0].id };
        let response = exchange(
            &fx,
            &fx.pad,
            request(&fx.pad, None, vec![queued(901, restore.clone())]),
        );
        assert_eq!(outcomes(&response), [Outcome::Applied]);
        assert_eq!(fx.host.library().spaces[0].essentials.len(), 2);
        assert!(fx.host.library().spaces[0]
            .essentials
            .iter()
            .any(|item| item.id == id(11)));
        assert!(response.library.unwrap().trash.is_empty());
        let twice = exchange(
            &fx,
            &fx.pad,
            request(&fx.pad, None, vec![queued(902, restore)]),
        );
        assert_eq!(
            outcomes(&twice),
            [Outcome::Refused],
            "a record goes back once"
        );

        // A record older than 30 days is gone.
        let removed = Removed::Item {
            space: id(1),
            space_name: "Work".into(),
            section: Section::Pinned,
            item: library().spaces[0].pinned[0].clone(),
        };
        fx.mac.add_trash("iPad", &removed, NOW).unwrap();
        assert_eq!(
            fx.mac
                .trash(NOW + crate::library::TRASH_KEEP_SECS - 1)
                .unwrap()
                .len(),
            1
        );
        assert!(fx
            .mac
            .trash(NOW + crate::library::TRASH_KEEP_SECS)
            .unwrap()
            .is_empty());
    }

    /// A Mac whose browser may do one thing more before it applies an
    /// edit, or lose its answer; it notes how many records the sync file
    /// held when the browser was asked.
    struct Racing {
        inner: MemoryHost,
        dir: std::path::PathBuf,
        kept_when_asked: std::sync::Mutex<Vec<usize>>,
        meanwhile: Option<OpenTab>,
        lost: bool,
        refused: bool,
    }

    impl LibraryHost for Racing {
        fn read(&self) -> Result<crate::library::HostView, crate::library::HostError> {
            self.inner.read()
        }

        fn apply(
            &self,
            op: &Op,
            careful: bool,
        ) -> Result<crate::library::Applied, crate::library::HostError> {
            let held = Sidecar::open(&self.dir).unwrap().trash(NOW).unwrap().len();
            self.kept_when_asked.lock().unwrap().push(held);
            if let Some(tab) = &self.meanwhile {
                self.inner.state.lock().unwrap().1.push(tab.clone());
            }
            if self.lost {
                return Err(crate::library::HostError);
            }
            if self.refused {
                return Ok(crate::library::Applied::outcome(Outcome::Refused));
            }
            self.inner.apply(op, careful)
        }

        fn preview(
            &self,
            op: &Op,
            careful: bool,
        ) -> Result<crate::library::Applied, crate::library::HostError> {
            self.inner.preview(op, careful)
        }

        fn devices_changed(&self) {}
    }

    fn racing(dir: &std::path::Path) -> (Racing, Sidecar, String) {
        let mac = Sidecar::open(dir).unwrap();
        let phone = mac.add_device("iPhone", 1).unwrap().id;
        let host = Racing {
            inner: fixture().host,
            dir: dir.to_path_buf(),
            kept_when_asked: std::sync::Mutex::new(Vec::new()),
            meanwhile: None,
            lost: false,
            refused: false,
        };
        (host, mac, phone)
    }

    fn delete_work(phone: &str, n: u32) -> StateRequest {
        request(phone, None, vec![queued(n, Op::SpaceDelete { id: id(1) })])
    }

    #[test]
    fn a_devices_delete_is_kept_before_the_browser_makes_it() {
        let dir = tempfile::tempdir().unwrap();
        let (host, mac, phone) = racing(dir.path());
        let response = handle_state(&host, &mac, &phone, delete_work(&phone, 900), NOW)
            .unwrap()
            .response;
        assert_eq!(outcomes(&response), [Outcome::Applied]);
        assert_eq!(
            *host.kept_when_asked.lock().unwrap(),
            [1],
            "the record was there before the browser deleted"
        );
        let trash = mac.trash(NOW).unwrap();
        assert_eq!(trash.len(), 1);
        assert!(matches!(
            &trash[0].removed,
            Removed::Space { space, open } if space.id == id(1) && open.len() == 1
        ));
    }

    #[test]
    fn the_record_holds_what_went_when_more_went_than_foreseen() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mac, phone) = racing(dir.path());
        // The owner opened a tab in the space just before the delete.
        host.meanwhile = Some(OpenTab {
            space: id(1),
            item: crate::library::LibItem {
                id: id(32),
                url: "https://late.example/".into(),
                title: "Late".into(),
                folder: None,
            },
        });
        handle_state(&host, &mac, &phone, delete_work(&phone, 900), NOW).unwrap();
        let trash = mac.trash(NOW).unwrap();
        assert_eq!(trash.len(), 1, "made true, not kept twice");
        let Removed::Space { open, .. } = &trash[0].removed else {
            panic!("a space record");
        };
        assert_eq!(
            open.iter().map(|item| item.id.clone()).collect::<Vec<_>>(),
            [id(31), id(32)]
        );
    }

    #[test]
    fn a_delete_the_browser_did_not_make_leaves_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mac, phone) = racing(dir.path());
        host.refused = true;
        let response = handle_state(&host, &mac, &phone, delete_work(&phone, 900), NOW)
            .unwrap()
            .response;
        assert_eq!(outcomes(&response), [Outcome::Refused]);
        assert!(mac.trash(NOW).unwrap().is_empty());

        // The browser's answer is lost: the device tries again later.
        host.refused = false;
        host.lost = true;
        assert!(matches!(
            handle_state(&host, &mac, &phone, delete_work(&phone, 901), NOW),
            Err(HubError::Library)
        ));
        assert_eq!(*host.kept_when_asked.lock().unwrap(), [1, 1]);
        assert!(mac.trash(NOW).unwrap().is_empty());
        assert_eq!(
            mac.applied_op(&phone, &id(901)).unwrap(),
            None,
            "not answered, so sent again"
        );
    }

    #[test]
    fn the_mac_puts_back_a_record_itself() {
        let fx = fixture();
        exchange(
            &fx,
            &fx.phone,
            request(
                &fx.phone,
                None,
                vec![queued(900, remove(13, "https://wiki.example/"))],
            ),
        );
        let entry = fx.mac.trash(NOW).unwrap()[0].id;
        assert_eq!(
            restore_trash(&fx.host, &fx.mac, entry, NOW).unwrap(),
            Outcome::Applied
        );
        assert_eq!(fx.host.library(), library());
        assert!(fx.mac.trash(NOW).unwrap().is_empty());
        assert_eq!(
            restore_trash(&fx.host, &fx.mac, entry, NOW).unwrap(),
            Outcome::Refused
        );
    }

    #[test]
    fn the_careful_setting_changes_what_a_delete_does() {
        let fx = fixture();
        assert!(
            !fx.mac.careful_deletes().unwrap(),
            "deletes sync by default"
        );
        let response = exchange(
            &fx,
            &fx.phone,
            request(
                &fx.phone,
                None,
                vec![
                    queued(900, Op::SetCarefulDeletes { careful: true }),
                    queued(901, remove(13, "https://wiki.example/")),
                    queued(902, Op::SpaceDelete { id: id(1) }),
                ],
            ),
        );
        assert_eq!(
            outcomes(&response),
            [Outcome::Applied, Outcome::Applied, Outcome::Refused]
        );
        let lib = response.library.unwrap();
        assert!(lib.settings.careful_deletes, "the setting syncs");
        assert!(
            lib.trash.is_empty(),
            "nothing was lost, so nothing recorded"
        );
        assert!(lib.spaces[0].pinned.is_empty());
        assert!(
            fx.host
                .open()
                .iter()
                .any(|tab| tab.item.url == "https://wiki.example/"),
            "kept as an open tab on the Mac"
        );
        assert_eq!(lib.spaces.len(), 2, "a space with things in it stays");
        assert!(fx.mac.careful_deletes().unwrap());
    }

    #[test]
    fn presence_is_replaced_listed_for_others_and_purged_on_removal() {
        let fx = fixture();
        let publish = |device: &str, urls: &[&str]| {
            let mut request = request(device, None, vec![]);
            request.presence = Some(Presence::bounded(urls.iter().map(|url| tab(url))));
            request.kind = Some("iPhone".into());
            handle_state(&fx.host, &fx.mac, device, request, NOW).unwrap()
        };
        assert!(publish(&fx.phone, &["https://a.example/"]).changed);
        assert!(
            !publish(&fx.phone, &["https://a.example/"]).changed,
            "the same tabs again"
        );
        assert!(publish(&fx.phone, &["https://b.example/"]).changed);
        assert_eq!(fx.host.changes(), 2, "the Mac hears of each change");

        let seen = exchange(&fx, &fx.pad, request(&fx.pad, None, vec![]));
        let ids: Vec<&str> = seen
            .devices
            .iter()
            .map(|device| device.id.as_str())
            .collect();
        assert_eq!(
            ids,
            [fx.mac.mac_id().unwrap().as_str(), fx.phone.as_str()],
            "the Mac first, never the asker"
        );
        assert_eq!(seen.devices[0].kind, MAC_KIND);
        assert_eq!(seen.devices[0].name, "Studio Mac");
        assert_eq!(seen.devices[0].tabs[0].url, "https://open.example/");
        assert_eq!(seen.devices[1].kind, "iPhone");
        assert_eq!(seen.devices[1].last_seen, Some(NOW));
        assert_eq!(
            seen.devices[1]
                .tabs
                .iter()
                .map(|tab| tab.url.as_str())
                .collect::<Vec<_>>(),
            ["https://b.example/"],
            "replaced, not merged"
        );

        assert_eq!(fx.mac.revoke(&fx.phone).unwrap(), 1);
        let after = exchange(&fx, &fx.pad, request(&fx.pad, None, vec![]));
        assert_eq!(
            after.devices.len(),
            1,
            "a removed device is gone with its tabs"
        );
        assert_eq!(fx.mac.rows("presence"), 0);
        assert_eq!(fx.mac.rows("applied_ops"), 0);
    }

    #[test]
    fn a_device_that_is_not_linked_gets_nothing() {
        let fx = fixture();
        let waiting = fx.mac.add_pending_device("Stranger", 3).unwrap().id;
        assert!(matches!(
            handle_state(
                &fx.host,
                &fx.mac,
                &waiting,
                request(&waiting, None, vec![]),
                NOW
            ),
            Err(HubError::WrongDevice)
        ));
        // Nor is it listed to linked devices, even with tabs on record.
        fx.mac
            .save_presence(
                &waiting,
                Some("iPad"),
                &Presence {
                    tabs: vec![tab("https://x.example/")],
                },
                NOW,
            )
            .unwrap();
        let seen = exchange(&fx, &fx.phone, request(&fx.phone, None, vec![]));
        assert!(seen.devices.iter().all(|device| device.id != waiting));
        assert_eq!(fx.host.library(), library(), "and nothing changed");
    }

    #[test]
    fn requests_out_of_bounds_are_refused() {
        let fx = fixture();
        let op = || queued(900, Op::SetCarefulDeletes { careful: true });
        let cases: [(&str, StateRequest, &str); 6] = [
            ("another device", request(&fx.pad, None, vec![]), "wrong"),
            (
                "too many edits",
                request(
                    &fx.phone,
                    None,
                    (0..u32::try_from(MAX_OPS_PER_MESSAGE).unwrap() + 1)
                        .map(|n| queued(n, Op::SetCarefulDeletes { careful: true }))
                        .collect(),
                ),
                "invalid",
            ),
            (
                "an edit id twice",
                request(&fx.phone, None, vec![op(), op()]),
                "invalid",
            ),
            (
                "a bad edit",
                request(
                    &fx.phone,
                    None,
                    vec![queued(
                        901,
                        Op::ItemRemove {
                            id: id(1),
                            expect_url: String::new(),
                        },
                    )],
                ),
                "invalid",
            ),
            (
                "too many tabs",
                StateRequest {
                    presence: Some(Presence {
                        tabs: vec![
                            tab("https://a.example/");
                            crate::presence::MAX_PRESENCE_TABS + 1
                        ],
                    }),
                    ..request(&fx.phone, None, vec![])
                },
                "invalid",
            ),
            (
                "a control character in the kind",
                StateRequest {
                    kind: Some("i\nPad".into()),
                    ..request(&fx.phone, None, vec![])
                },
                "invalid",
            ),
        ];
        for (name, request, expected) in cases {
            let error = handle_state(&fx.host, &fx.mac, &fx.phone, request, NOW).unwrap_err();
            let matched = match expected {
                "wrong" => matches!(error, HubError::WrongDevice),
                _ => matches!(error, HubError::Wire(WireError::Invalid)),
            };
            assert!(matched, "{name}: {error:?}");
            assert_eq!(error.status(), 400, "{name}");
        }
        assert!(!fx.mac.careful_deletes().unwrap(), "nothing applied");
    }

    #[test]
    fn a_mac_page_no_device_could_take_stays_on_the_mac_and_sync_goes_on() {
        use crate::library::{LibItem, LibSpace};
        let fx = fixture();
        let long = format!(
            "https://long.example/{}",
            "x".repeat(crate::wire::MAX_URL_BYTES)
        );
        let page = |n: u32, url: &str| LibItem {
            id: id(n),
            url: url.into(),
            title: "Page".into(),
            folder: None,
        };
        fx.host.state.lock().unwrap().0.spaces[0]
            .essentials
            .push(page(14, &long));
        let removed = Removed::Space {
            space: LibSpace {
                id: id(5),
                name: "Old".into(),
                look: Default::default(),
                essentials: vec![page(51, &long)],
                pinned: Vec::new(),
            },
            open: vec![page(52, "https://short.example/")],
        };
        fx.mac.add_trash("iPad", &removed, NOW).unwrap();

        let lib = exchange(&fx, &fx.phone, request(&fx.phone, None, vec![]))
            .library
            .unwrap();
        assert!(lib.is_valid());
        let urls: Vec<&str> = lib.spaces[0]
            .essentials
            .iter()
            .map(|item| item.url.as_str())
            .collect();
        assert_eq!(urls, ["https://mail.example/", "https://docs.example/"]);
        let Removed::Space { space, open } = &lib.trash[0].removed else {
            panic!("the record of the space is listed");
        };
        assert!(space.essentials.is_empty());
        assert_eq!(open.len(), 1);

        // Putting it back restores the long page too: the Mac kept it whole.
        let restore = Op::TrashRestore {
            entry: lib.trash[0].id,
        };
        let response = exchange(
            &fx,
            &fx.phone,
            request(&fx.phone, None, vec![queued(900, restore)]),
        );
        assert_eq!(outcomes(&response), [Outcome::Applied]);
        let held = fx.host.library();
        let old = held.spaces.iter().find(|space| space.id == id(5)).unwrap();
        assert_eq!(old.essentials[0].url, long);
    }

    #[test]
    fn a_failing_browser_answers_unavailable_and_keeps_what_applied() {
        let fx = fixture();
        fx.host
            .failing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let error = handle_state(
            &fx.host,
            &fx.mac,
            &fx.phone,
            request(
                &fx.phone,
                None,
                vec![queued(900, remove(11, "https://mail.example/"))],
            ),
            NOW,
        )
        .unwrap_err();
        assert_eq!(error.status(), 503);
        assert_eq!(
            fx.mac.applied_op(&fx.phone, &id(900)).unwrap(),
            None,
            "not logged, so it is tried again"
        );
    }

    #[test]
    fn the_hello_names_the_library_only_when_served() {
        let (store, _) = crate::test_support::store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        assert!(hello(store.as_ref(), &mac, false)
            .unwrap()
            .features
            .is_empty());
        assert_eq!(
            hello(store.as_ref(), &mac, true).unwrap().features,
            [FEATURE_STATE]
        );
    }
}
