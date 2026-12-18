//! Everything the app keeps on the phone: history in `zephium-store`, the
//! saved tabs and settings, and the pairing with the Mac through
//! `zephium-sync`. Blocking calls; the app runs them off the main thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use zephium_core::ids::{ProfileId, SpaceId};
use zephium_core::ports::store::{HistoryPageError, SessionLoad};
use zephium_core::profiles::ProfileKind;
use zephium_core::session::{PersistedProfile, PersistedSpace, SessionState};
use zephium_sync::client::{self, PairingLink, SyncError, SyncReport};
use zephium_sync::SharedStore;

use crate::approval::PendingPairing;
use crate::contract::{HistoryEntry, Link, MacSession, MacSpace, Settings, SyncStatus};
use crate::files;
use crate::model::SavedTabs;
use crate::nav_button::ButtonPlaces;

const TABS_FILE: &str = "tabs.json";
const PREFS_FILE: &str = "settings.json";
const LINK_FILE: &str = "pairing-link";
/// A pairing that waits for the Mac's approval ([`PendingPairing`]).
const PENDING_FILE: &str = "pairing-pending";
const MAX_PENDING_FILE_BYTES: u64 = 8 * 1024;
const MAX_TABS_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PREFS_FILE_BYTES: u64 = 64 * 1024;
/// Most history rows one read returns.
const MAX_HISTORY_LIMIT: u32 = 200;
/// Longest wait for the history database to open at startup.
const WARM_UP_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
/// Longest address or title recorded, in bytes.
const MAX_RECORDED_TEXT: usize = 8 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("the app's data folder could not be made: {0}")]
    Folder(std::io::Error),
    #[error("history could not be opened: {0}")]
    Store(String),
    #[error("history has no profile to record into: {0}")]
    Profile(#[from] zephium_sync::ProfileError),
}

/// Settings kept on the phone, with the sync switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prefs {
    #[serde(flatten)]
    pub settings: Settings,
    /// Sync runs once paired unless the person turns it off.
    #[serde(default = "default_true")]
    pub sync_enabled: bool,
    /// Where the floating navigation button rests, per kind of device.
    #[serde(default)]
    pub button: ButtonPlaces,
}

fn default_true() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            sync_enabled: true,
            button: ButtonPlaces::default(),
        }
    }
}

pub struct Backend {
    store: SharedStore,
    profile: ProfileId,
    dir: PathBuf,
    /// One sync run at a time, whatever started it.
    sync_lock: Mutex<()>,
}

/// A web address worth keeping in history: http(s), not too long.
pub fn recordable(url: &str) -> bool {
    url.len() <= MAX_RECORDED_TEXT
        && url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

fn first_session() -> SessionState {
    let profile = ProfileId::generate();
    let space = SpaceId::generate();
    SessionState {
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
    }
}

fn entry(visit: zephium_core::ports::store::HistoryVisit) -> HistoryEntry {
    HistoryEntry {
        id: visit.id,
        url: visit.url,
        title: visit.title,
        visited_at: visit.visited_at,
    }
}

impl Backend {
    /// Opens the store in `dir`. A new store gets one default profile, so
    /// visits have somewhere to go.
    pub fn open(dir: &Path) -> Result<Self, BackendError> {
        files::create_private_dir(dir).map_err(BackendError::Folder)?;
        let store = zephium_store::SqliteStore::open(dir)
            .map_err(|error| BackendError::Store(error.to_string()))?;
        Self::with_store(Arc::new(store), dir)
    }

    fn with_store(store: SharedStore, dir: &Path) -> Result<Self, BackendError> {
        if matches!(store.load_session(), SessionLoad::Absent) {
            store.save_session(first_session());
            if !store.flush() {
                return Err(BackendError::Store(
                    "the first profile was not saved".into(),
                ));
            }
        }
        // The oldest persistent profile, as `zephium_sync::primary_profile`
        // picks it; read from the session so a cold history database (its
        // first open can outlast the store's read timeout) cannot hide it.
        let profile = match store.load_session() {
            SessionLoad::Loaded { state, .. } => state
                .profiles
                .iter()
                .filter(|p| !matches!(p.kind, ProfileKind::Incognito))
                .map(|p| p.id)
                .min(),
            _ => None,
        };
        let profile = match profile {
            Some(profile) => profile,
            None => zephium_sync::primary_profile(store.as_ref())?,
        };
        // Opens the profile's history database now, off the main thread, so
        // the first read a person or a sync makes finds it open. Its first
        // open can outlast one read's timeout; the store goes on opening it,
        // and a later read waits in its queue behind that work.
        let warm_until = Instant::now() + WARM_UP_LIMIT;
        while matches!(
            store.history_page_checked(profile, "", None, None, 1),
            Err(HistoryPageError::TimedOut)
        ) && Instant::now() < warm_until
        {}
        Ok(Self {
            store,
            profile,
            dir: dir.to_owned(),
            sync_lock: Mutex::new(()),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Keeps a visit. Only web addresses are kept; the caller never passes a
    /// private tab's page.
    pub fn record_visit(&self, url: &str, title: &str) {
        if recordable(url) {
            self.store
                .record_visit(self.profile, url.to_owned(), truncate(title).to_owned());
        }
    }

    /// Gives the newest recent visit to `url` the page's final title.
    pub fn amend_title(&self, url: &str, title: &str) {
        if recordable(url) && !title.is_empty() {
            self.store
                .amend_visit_title(self.profile, url.to_owned(), truncate(title).to_owned());
        }
    }

    /// Visits matching `query`, newest first, one per address.
    pub fn search(&self, query: &str, limit: u32) -> Vec<HistoryEntry> {
        let limit = limit.clamp(1, MAX_HISTORY_LIMIT);
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let visits = self
            .store
            .history_page_checked(self.profile, query, None, None, MAX_HISTORY_LIMIT)
            .unwrap_or_default();
        let mut seen = HashSet::new();
        visits
            .into_iter()
            .filter(|visit| seen.insert(visit.url.clone()))
            .take(limit as usize)
            .map(entry)
            .collect()
    }

    /// One page of visits, newest first, older than the visit `before`.
    pub fn page(&self, before: Option<i64>, limit: u32) -> Vec<HistoryEntry> {
        let limit = limit.clamp(1, MAX_HISTORY_LIMIT);
        self.store
            .history_page_checked(self.profile, "", None, before, limit)
            .unwrap_or_default()
            .into_iter()
            .map(entry)
            .collect()
    }

    /// Forgets every visit to each address, here and, at the next sync, on
    /// the Mac.
    pub fn forget(&self, urls: &[String]) -> Result<(), String> {
        let urls: Vec<String> = urls
            .iter()
            .filter(|url| !url.is_empty() && url.len() <= MAX_RECORDED_TEXT)
            .cloned()
            .collect();
        client::forget_history(self.store.as_ref(), self.profile, &self.dir, &urls)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Clears visits with `start <= visited_at < end`, here and on the Mac.
    pub fn clear(&self, start: i64, end: i64) -> Result<(), String> {
        client::clear_history(self.store.as_ref(), self.profile, &self.dir, start, end)
            .map_err(|error| error.to_string())
    }

    /// Writes buffered visits before the app may be suspended.
    pub fn flush(&self, deadline: Instant) -> bool {
        self.store.flush_until(deadline)
    }

    /// One sync run with the Mac. Waits for a run already going.
    pub fn sync(&self, link: &PairingLink) -> Result<SyncReport, SyncError> {
        let _running = self
            .sync_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        client::sync_once(self.store.clone(), &self.dir, link)
    }

    /// When this phone last finished a sync with the paired Mac.
    pub fn last_sync_at(&self, link: &PairingLink) -> Option<i64> {
        client::last_sync_at(&self.dir, link).ok().flatten()
    }
}

/// The small files beside the store: saved tabs, settings and the pairing.
/// They need no store, so the app reads them before history opens.
#[derive(Debug, Clone)]
pub struct AppFiles {
    dir: PathBuf,
}

impl AppFiles {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
        }
    }

    pub fn load_tabs(&self) -> SavedTabs {
        files::read_json(&self.dir.join(TABS_FILE), MAX_TABS_FILE_BYTES).unwrap_or_default()
    }

    pub fn save_tabs(&self, tabs: &SavedTabs) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(tabs).map_err(std::io::Error::other)?;
        files::write_private(&self.dir.join(TABS_FILE), &bytes)
    }

    pub fn load_prefs(&self) -> Prefs {
        files::read_json(&self.dir.join(PREFS_FILE), MAX_PREFS_FILE_BYTES).unwrap_or_default()
    }

    pub fn save_prefs(&self, prefs: &Prefs) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(prefs).map_err(std::io::Error::other)?;
        files::write_private(&self.dir.join(PREFS_FILE), &bytes)
    }

    /// The saved pairing, if any.
    pub fn link(&self) -> Option<PairingLink> {
        let bytes = files::read_bounded(&self.dir.join(LINK_FILE), client::MAX_LINK_CHARS as u64)?;
        PairingLink::parse(std::str::from_utf8(&bytes).ok()?).ok()
    }

    /// Checks a scanned pairing link and keeps it (file mode 0600) as a
    /// pairing that waits for the Mac's approval. A present pairing stays
    /// until the new one is approved.
    pub fn begin_pairing(&self, text: &str, now: i64) -> Result<PendingPairing, String> {
        let link = PairingLink::parse(text).map_err(|error| error.to_string())?;
        let pending = PendingPairing::new(&link, now)?;
        self.save_pending(&pending)
            .map_err(|error| format!("the pairing could not be saved: {error}"))?;
        Ok(pending)
    }

    /// The pairing that waits for approval, if any.
    pub fn pending(&self) -> Option<PendingPairing> {
        files::read_json(&self.dir.join(PENDING_FILE), MAX_PENDING_FILE_BYTES)
    }

    pub fn save_pending(&self, pending: &PendingPairing) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(pending).map_err(std::io::Error::other)?;
        files::write_private(&self.dir.join(PENDING_FILE), &bytes)
    }

    /// Forgets a pairing that waits for approval.
    pub fn clear_pending(&self) -> std::io::Result<()> {
        remove(&self.dir.join(PENDING_FILE))
    }

    /// Keeps `link`, approved by the Mac, as this device's pairing (file mode
    /// 0600), and forgets the pairing that waited.
    pub fn finish_pairing(&self, link: &PairingLink) -> Result<(), String> {
        files::write_private(&self.dir.join(LINK_FILE), link.to_link_string().as_bytes())
            .map_err(|error| format!("the pairing could not be saved: {error}"))?;
        client::begin_pairing(&self.dir, link)
            .map_err(|error| format!("the pairing could not be saved: {error}"))?;
        self.clear_pending()
            .map_err(|error| format!("the pairing could not be saved: {error}"))
    }

    /// Forgets the pairing, and one waiting for approval. History stays.
    pub fn unpair(&self) -> std::io::Result<()> {
        remove(&self.dir.join(LINK_FILE))?;
        self.clear_pending()
    }
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The Mac's saved spaces, asked for when a person opens them.
pub fn mac_session(link: &PairingLink) -> Result<MacSession, String> {
    let session = client::fetch_mac_session(link).map_err(|error| error.to_string())?;
    let links = |tabs: Vec<zephium_sync::wire::MacTab>| {
        tabs.into_iter()
            .map(|tab| Link {
                url: tab.url,
                title: tab.title,
            })
            .collect()
    };
    Ok(MacSession {
        spaces: session
            .spaces
            .into_iter()
            .map(|space| MacSpace {
                name: space.name,
                favorites: links(space.favorites),
                pinned: links(space.pinned),
                today: links(space.today),
            })
            .collect(),
    })
}

/// The Mac's short name: the first label of its MagicDNS name.
pub fn mac_name(link: &PairingLink) -> Option<String> {
    link.host
        .as_deref()
        .and_then(|host| host.split('.').next())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// The sync status the chrome shows.
pub fn sync_status(
    link: Option<&PairingLink>,
    enabled: bool,
    last_sync_at: Option<i64>,
    last_error: Option<String>,
) -> SyncStatus {
    SyncStatus {
        paired: link.is_some(),
        enabled,
        last_sync_at: link.and(last_sync_at),
        last_error: link.and(last_error),
        mac_name: link.and_then(mac_name),
        pairing: None,
    }
}

fn truncate(text: &str) -> &str {
    if text.len() <= MAX_RECORDED_TEXT {
        return text;
    }
    let mut end = MAX_RECORDED_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "zephium-sync://pair?v=1&mac=mac1&device=dev1&host=studio.tail1.ts.net&ips=100.64.0.7&port=47821&secret=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn open() -> (tempfile::TempDir, Backend) {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open(dir.path()).unwrap();
        (dir, backend)
    }

    fn files() -> (tempfile::TempDir, AppFiles) {
        let dir = tempfile::tempdir().unwrap();
        let files = AppFiles::new(dir.path());
        (dir, files)
    }

    #[test]
    fn a_new_store_takes_visits_and_finds_them() {
        let (_dir, backend) = open();
        backend.record_visit("https://example.com/", "Example Domain");
        backend.record_visit("https://rust-lang.org/", "Rust");
        backend.record_visit("about:blank", "");
        backend.record_visit("javascript:alert(1)", "");
        let page = backend.page(None, 50);
        let urls: Vec<&str> = page.iter().map(|e| e.url.as_str()).collect();
        assert_eq!(urls.len(), 2, "{urls:?}");
        assert!(urls.contains(&"https://example.com/"));
        let found = backend.search("Example", 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://example.com/");
        assert!(backend.search("   ", 10).is_empty());
    }

    #[test]
    fn history_survives_a_reopen_and_forget_and_clear_remove_it() {
        let dir = tempfile::tempdir().unwrap();
        {
            let backend = Backend::open(dir.path()).unwrap();
            backend.record_visit("https://a.test/", "A");
            backend.record_visit("https://b.test/", "B");
            assert!(backend.flush(Instant::now() + std::time::Duration::from_secs(5)));
        }
        let backend = Backend::open(dir.path()).unwrap();
        assert_eq!(backend.page(None, 50).len(), 2);
        backend.forget(&["https://a.test/".into()]).unwrap();
        let left: Vec<String> = backend.page(None, 50).into_iter().map(|e| e.url).collect();
        assert_eq!(left, ["https://b.test/"]);
        backend.clear(0, i64::MAX / 2).unwrap();
        assert!(backend.page(None, 50).is_empty());
    }

    #[test]
    fn paging_goes_back_from_the_last_entry() {
        let (_dir, backend) = open();
        for i in 0..5 {
            backend.record_visit(&format!("https://{i}.test/"), "");
        }
        let first = backend.page(None, 3);
        assert_eq!(first.len(), 3);
        let rest = backend.page(first.last().map(|e| e.id), 3);
        assert_eq!(rest.len(), 2);
        assert!(rest.iter().all(|e| first.iter().all(|f| f.id != e.id)));
    }

    #[test]
    fn tabs_and_prefs_round_trip_and_default() {
        let (_dir, backend) = files();
        assert_eq!(backend.load_tabs(), SavedTabs::default());
        assert!(backend.load_prefs().sync_enabled);
        let prefs = Prefs {
            settings: Settings {
                search_engine: crate::contract::SearchEngine::Google,
                content_blocking: false,
                page_layout: crate::contract::PageLayout::Standard,
            },
            sync_enabled: false,
            button: ButtonPlaces {
                phone: crate::nav_button::Anchor::Bottom,
                pad: crate::nav_button::Anchor::Left,
            },
        };
        backend.save_prefs(&prefs).unwrap();
        assert_eq!(backend.load_prefs(), prefs);
        let tabs = SavedTabs {
            tabs: vec![crate::model::SavedTab {
                url: "https://a.test/".into(),
                title: "A".into(),
            }],
            active: Some(0),
        };
        backend.save_tabs(&tabs).unwrap();
        assert_eq!(backend.load_tabs(), tabs);
    }

    #[test]
    fn settings_kept_before_the_page_layout_keep_their_values() {
        let (dir, backend) = files();
        std::fs::write(
            dir.path().join(PREFS_FILE),
            r#"{"searchEngine":"google","contentBlocking":false,"syncEnabled":false}"#,
        )
        .unwrap();
        let prefs = backend.load_prefs();
        assert_eq!(
            prefs.settings.search_engine,
            crate::contract::SearchEngine::Google
        );
        assert!(!prefs.settings.content_blocking && !prefs.sync_enabled);
        assert_eq!(
            prefs.settings.page_layout,
            crate::contract::PageLayout::Whole
        );
        assert_eq!(prefs.button, ButtonPlaces::default());
    }

    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_scanned_link_waits_for_approval_and_only_the_approved_one_is_kept() {
        let (dir, backend) = files();
        assert!(backend.link().is_none() && backend.pending().is_none());
        assert!(backend.begin_pairing("https://example.com/", 1).is_err());
        assert!(backend
            .begin_pairing("zephium-sync://pair?v=1&mac=m", 1)
            .is_err());
        assert!(backend.pending().is_none(), "a refused link keeps nothing");

        let pending = backend.begin_pairing(LINK, 100).unwrap();
        assert_eq!(backend.pending(), Some(pending.clone()));
        assert_eq!(pending.started_at, 100);
        assert!(
            backend.link().is_none(),
            "not paired before the Mac approves"
        );
        #[cfg(unix)]
        assert_eq!(mode(&dir.path().join(PENDING_FILE)), 0o600);

        let scanned = pending.scanned().unwrap();
        let value = zephium_sync::auth::b64(&[2u8; zephium_sync::auth::SHARE_BYTES]);
        let approved = scanned.linked(&pending.share, &value);
        backend.finish_pairing(&approved).unwrap();
        assert!(backend.pending().is_none());
        let kept = backend.link().unwrap();
        assert_eq!(kept.device_id, "dev1");
        assert_eq!(mac_name(&kept).as_deref(), Some("studio"));
        assert_eq!(
            kept.to_link_string().as_str(),
            approved.to_link_string().as_str()
        );
        assert_ne!(
            kept.to_link_string().as_str(),
            scanned.to_link_string().as_str(),
            "kept with the key the Mac approved, not the code's secret"
        );
        #[cfg(unix)]
        assert_eq!(mode(&dir.path().join(LINK_FILE)), 0o600);
        let status = sync_status(Some(&kept), true, Some(5), None);
        assert!(status.paired && status.enabled && status.pairing.is_none());

        backend.begin_pairing(LINK, 200).unwrap();
        backend.unpair().unwrap();
        backend.unpair().unwrap();
        assert!(backend.link().is_none() && backend.pending().is_none());
        let status = sync_status(None, true, Some(5), Some("x".into()));
        assert!(!status.paired);
        assert_eq!(status.last_sync_at, None);
        assert_eq!(status.last_error, None);
    }

    #[test]
    fn an_unreachable_mac_reads_as_tailscale_off() {
        let (dir, backend) = open();
        // Port 9 on loopback: nothing listens, the connection is refused.
        let link = PairingLink::parse("zephium-sync://pair?v=1&mac=mac1&device=dev1&ips=127.0.0.1&port=9&secret=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
            .unwrap();
        AppFiles::new(dir.path()).finish_pairing(&link).unwrap();
        let error = backend.sync(&link).unwrap_err();
        assert_eq!(error.to_string(), "Mac not reachable – is Tailscale on?");
    }
}
