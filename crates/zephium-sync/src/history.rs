//! History reads and writes through the `Store` port.

use std::collections::HashSet;
use std::sync::mpsc;
use std::time::Duration;

use zephium_core::downloads::DownloadStoreReply;
use zephium_core::extension_data::{HistoryReply, HistoryRequest};
use zephium_core::ids::ProfileId;
use zephium_core::ports::store::{HistoryPageError, ImportedVisit, Store};

use crate::wire::{
    Coverage, Tombstone, WireVisit, MAX_TITLE_BYTES, MAX_URL_BYTES, MAX_VISITS_PER_MESSAGE,
    VISIT_BYTES_BUDGET,
};

/// Visits read from the store per page; the store's own page bound.
const PAGE: u32 = 200;
/// Addresses one forget call may carry; the store's own bound.
const FORGET_CHUNK: usize = 100;
/// How long the store may take to list its profiles.
const PROFILE_LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// The Mac amends a visit's title up to 60 s after recording it; a visit
/// younger than this is held back so it leaves with its final title.
pub(crate) const TITLE_SETTLE_SECS: i64 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    #[error("the store did not list its profiles")]
    Unavailable,
    #[error("the store has no profile that keeps history")]
    None,
}

/// The profile sync uses: the oldest registered profile whose history can be
/// read. Profile ids are ULIDs, so the oldest is the first one made, which is
/// the default profile. Private profiles are never registered in the store.
///
/// Only a profile the store reports unavailable (degraded or not registered)
/// is passed over. A busy or slow store fails the whole choice instead, so a
/// cold first profile never sends sync to the next one.
pub fn primary_profile(store: &dyn Store) -> Result<ProfileId, ProfileError> {
    let (tx, rx) = mpsc::channel();
    let admitted = store.download_recovery_profiles(Box::new(move |reply| {
        let _ = tx.send(reply);
    }));
    if !admitted {
        return Err(ProfileError::Unavailable);
    }
    let DownloadStoreReply::Profiles(mut profiles) = rx
        .recv_timeout(PROFILE_LIST_TIMEOUT)
        .map_err(|_| ProfileError::Unavailable)?
    else {
        return Err(ProfileError::Unavailable);
    };
    profiles.sort();
    for profile in profiles {
        match store.history_page_checked(profile, "", None, None, 1) {
            Ok(_) => return Ok(profile),
            Err(HistoryPageError::Unavailable) => {}
            Err(_) => return Err(ProfileError::Unavailable),
        }
    }
    Err(ProfileError::None)
}

/// The highest `history.id` in the profile, or 0 when it has none.
pub(crate) fn top_id(store: &dyn Store, profile: ProfileId) -> Result<i64, HistoryPageError> {
    Ok(store
        .history_page_checked(profile, "", None, None, 1)?
        .first()
        .map_or(0, |visit| visit.id))
}

/// Ids of visits with `history.id > after` whose `(url, visited_at)` is in
/// `keys`: the rows an import just made.
pub(crate) fn ids_after(
    store: &dyn Store,
    profile: ProfileId,
    after: i64,
    keys: &HashSet<(String, i64)>,
) -> Result<Vec<i64>, HistoryPageError> {
    let mut ids = Vec::new();
    let mut before = None;
    loop {
        let page = store.history_page_checked(profile, "", None, before, PAGE)?;
        let short = page.len() < PAGE as usize;
        for visit in page {
            if visit.id <= after {
                return Ok(ids);
            }
            before = Some(visit.id);
            if keys.contains(&(visit.url, visit.visited_at)) {
                ids.push(visit.id);
            }
        }
        if short {
            return Ok(ids);
        }
    }
}

/// Visits past a cursor, oldest first, within one message's bounds.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Export {
    pub visits: Vec<WireVisit>,
    /// The highest `history.id` the receiver now holds.
    pub cursor: i64,
    pub more: bool,
}

/// Reads visits with `history.id > cursor`. With `hold_now`, the export
/// stops before the first visit recorded inside the title-settling window, so
/// the cursor never passes a visit that was not sent. Rows in `skip` (visits
/// this side received from the other) are passed over, never sent back.
pub(crate) fn export_after(
    store: &dyn Store,
    profile: ProfileId,
    cursor: i64,
    hold_now: Option<i64>,
    skip: &HashSet<i64>,
) -> Result<Export, HistoryPageError> {
    let cursor = cursor.max(0);
    // Pages come newest first; collect back to the cursor, then send oldest
    // first so a partial message never skips a visit.
    let mut newer = Vec::new();
    let mut before = None;
    loop {
        let page = store.history_page_checked(profile, "", None, before, PAGE)?;
        let short = page.len() < PAGE as usize;
        let mut reached = false;
        for visit in page {
            if visit.id <= cursor {
                reached = true;
                break;
            }
            before = Some(visit.id);
            newer.push(visit);
        }
        if reached || short {
            break;
        }
    }
    let mut export = Export {
        visits: Vec::new(),
        cursor,
        more: false,
    };
    let mut bytes = 0usize;
    for visit in newer.into_iter().rev() {
        if let Some(now) = hold_now {
            let settling =
                visit.visited_at > now - TITLE_SETTLE_SECS && visit.visited_at <= now + 5;
            if settling {
                return Ok(export);
            }
        }
        let visit_is_sendable = !skip.contains(&visit.id)
            && !visit.url.is_empty()
            && visit.url.len() <= MAX_URL_BYTES
            && visit.visited_at > 0;
        if visit_is_sendable {
            let wire = WireVisit {
                url: visit.url,
                title: truncate_title(visit.title),
                visited_at: visit.visited_at,
            };
            let size = wire.wire_bytes();
            if export.visits.len() == MAX_VISITS_PER_MESSAGE || bytes + size > VISIT_BYTES_BUDGET {
                export.more = true;
                return Ok(export);
            }
            bytes += size;
            export.visits.push(wire);
        }
        export.cursor = visit.id;
    }
    Ok(export)
}

fn truncate_title(mut title: String) -> String {
    if title.len() > MAX_TITLE_BYTES {
        let mut end = MAX_TITLE_BYTES;
        while !title.is_char_boundary(end) {
            end -= 1;
        }
        title.truncate(end);
    }
    title
}

/// Repeats one tombstone in the store. False when the store refused it.
pub(crate) fn apply_tombstone(
    store: &dyn Store,
    profile: ProfileId,
    tombstone: &Tombstone,
) -> bool {
    match tombstone {
        // The store forgets every visit to the address, also ones after `at`;
        // forgetting a page means forgetting it everywhere.
        Tombstone::ForgetUrl { url, .. } => store
            .forget_history_urls_checked(profile, std::slice::from_ref(url))
            .is_some(),
        Tombstone::ClearRange { start, end } => !matches!(
            store.extension_history(
                profile,
                HistoryRequest::RemoveRange {
                    start: *start,
                    end: *end,
                },
            ),
            HistoryReply::Failed
        ),
    }
}

/// Forgets addresses in the store, in chunks the store takes. Returns the
/// rows removed, or None when the store refused a chunk.
pub(crate) fn forget_urls(store: &dyn Store, profile: ProfileId, urls: &[String]) -> Option<u32> {
    let mut removed = 0u32;
    for chunk in urls.chunks(FORGET_CHUNK) {
        removed = removed.saturating_add(store.forget_history_urls_checked(profile, chunk)?);
    }
    Some(removed)
}

/// Imports visits no tombstone covers. Returns how many were new, or None
/// when the store refused them.
pub(crate) fn import(
    store: &dyn Store,
    profile: ProfileId,
    visits: Vec<WireVisit>,
    coverage: &Coverage,
) -> Option<u32> {
    let visits: Vec<ImportedVisit> = visits
        .into_iter()
        .filter(|visit| !coverage.covers(visit))
        .map(|visit| ImportedVisit {
            url: visit.url,
            title: visit.title,
            visited_at: visit.visited_at,
        })
        .collect();
    if visits.is_empty() {
        return Some(0);
    }
    store.import_history(profile, visits)
}
