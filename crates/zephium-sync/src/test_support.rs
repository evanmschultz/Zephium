//! Stores and helpers the sync tests share.

use std::collections::BTreeSet;
use std::sync::Arc;

use zephium_core::ids::{ProfileId, SpaceId};
use zephium_core::ports::store::{ImportedVisit, Store};
use zephium_core::profiles::ProfileKind;
use zephium_core::session::{PersistedProfile, PersistedSpace, SessionState};

use crate::SharedStore;

/// An in-memory store with one registered default profile.
pub(crate) fn store_with_profile() -> (SharedStore, ProfileId) {
    let store = zephium_store::SqliteStore::in_memory().unwrap();
    let profile = ProfileId::generate();
    let space = SpaceId::generate();
    store.save_session(SessionState {
        profiles: vec![PersistedProfile {
            id: profile,
            name: "Personal".into(),
            kind: ProfileKind::Default,
        }],
        spaces: vec![PersistedSpace {
            id: space,
            profile,
            name: "Space".into(),
            look: Default::default(),
        }],
        active_space: Some(space),
        ..SessionState::default()
    });
    assert!(store.flush(), "the session was not saved");
    (Arc::new(store), profile)
}

/// Adds visits with their own times.
pub(crate) fn add(store: &dyn Store, profile: ProfileId, visits: &[(&str, i64)]) {
    let visits = visits
        .iter()
        .map(|(url, visited_at)| ImportedVisit {
            url: (*url).into(),
            title: format!("Title of {url}"),
            visited_at: *visited_at,
        })
        .collect();
    assert!(store.import_history(profile, visits).is_some());
}

/// Every visit the profile holds, as `(url, visited_at)`.
pub(crate) fn visits(store: &dyn Store, profile: ProfileId) -> BTreeSet<(String, i64)> {
    let mut all = BTreeSet::new();
    let mut before = None;
    loop {
        let page = store
            .history_page_checked(profile, "", None, before, 200)
            .unwrap();
        let Some(last) = page.last() else {
            return all;
        };
        before = Some(last.id);
        all.extend(page.into_iter().map(|visit| (visit.url, visit.visited_at)));
    }
}

/// The set a list of `(url, visited_at)` pairs makes.
pub(crate) fn set(visits: &[(&str, i64)]) -> BTreeSet<(String, i64)> {
    visits
        .iter()
        .map(|(url, at)| ((*url).to_owned(), *at))
        .collect()
}
