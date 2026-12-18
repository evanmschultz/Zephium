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
use crate::sidecar::{Origins, Sidecar, SidecarError};
use crate::wire::{
    Hello, MacSession, MacSpace, MacTab, SyncRequest, SyncResponse, WireError, MAX_SESSION_TABS,
    MAX_TITLE_BYTES, MAX_URL_BYTES, WIRE_VERSION,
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
}

impl HubError {
    /// The HTTP status this error answers with.
    pub fn status(&self) -> u16 {
        match self {
            Self::Wire(WireError::TooLarge) => 413,
            Self::Wire(_) | Self::WrongDevice => 400,
            Self::Profile(_) | Self::Store | Self::Session => 503,
            Self::Sidecar(_) => 500,
        }
    }
}

pub fn hello(store: &dyn Store, sidecar: &Sidecar) -> Result<Hello, HubError> {
    Ok(Hello {
        wire: WIRE_VERSION,
        mac_id: sidecar.mac_id()?,
        profile: history::primary_profile(store)
            .ok()
            .map(|profile| profile.to_string()),
    })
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
