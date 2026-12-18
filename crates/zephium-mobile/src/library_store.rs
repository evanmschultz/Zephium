//! `library.json`: the phone's copy of the library, its unsent edits, which
//! space each saved tab is in, and the other devices as last heard. Written
//! whole, private to the app, like the other small files.
//!
//! Migration: a phone from before spaces has `tabs.json` and no
//! `library.json`. It loads as an empty library; its tabs then have no
//! space and show in the first space, and the first exchange that brings
//! spaces puts them there for good ([`crate::library_model`]).

use std::path::Path;

use serde::{Deserialize, Serialize};
use zephium_sync::library::{PhoneLibrary, QueuedOp, MAX_QUEUED_OPS};
use zephium_sync::presence::DeviceView;

use crate::files;
use crate::model::MAX_TABS;

pub const LIBRARY_FILE: &str = "library.json";
/// The library (3 MiB at most on the wire), a full queue of edits and the
/// tab places fit well under this.
pub const MAX_LIBRARY_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// The file format this build writes.
pub const FORMAT: u32 = 1;
/// Devices kept: every linked device and the Mac.
const MAX_KEPT_DEVICES: usize = 17;
/// Longest space or item id kept for a tab.
const MAX_ID_CHARS: usize = 128;
/// Longest address kept for a tab.
const MAX_URL_BYTES: usize = 8 * 1024;

/// Where one saved tab belongs, in the order `tabs.json` keeps the tabs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTabPlace {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLibrary {
    #[serde(default)]
    pub format: u32,
    #[serde(default)]
    pub library: PhoneLibrary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_space: Option<String>,
    #[serde(default)]
    pub tabs: Vec<SavedTabPlace>,
    #[serde(default)]
    pub devices: Vec<DeviceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_supported: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exchange_at: Option<i64>,
}

/// Where a loaded library came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// No file: a first launch, or a phone from before spaces.
    Fresh,
    Saved,
    /// A file this build cannot read (damaged, or from a newer build). It
    /// starts over; the next save replaces it.
    Unreadable,
}

fn short_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_CHARS && !id.chars().any(char::is_control)
}

impl SavedLibrary {
    /// Keeps what holds every bound; a saved file is only half trusted.
    fn sanitized(mut self) -> Self {
        if !self.library.confirmed.is_valid() {
            // Asks the Mac for its whole document again.
            self.library.confirmed = Default::default();
            self.library.version = None;
        }
        self.library.queue.retain(QueuedOp::is_valid);
        self.library.queue.truncate(MAX_QUEUED_OPS);
        self.devices.retain(DeviceView::is_valid);
        self.devices.truncate(MAX_KEPT_DEVICES);
        self.tabs.truncate(MAX_TABS);
        self.tabs.retain(|place| place.url.len() <= MAX_URL_BYTES);
        for place in &mut self.tabs {
            place.space = place.space.take().filter(|id| short_id(id));
            place.item = place.item.take().filter(|id| short_id(id));
        }
        self.current_space = self.current_space.take().filter(|id| short_id(id));
        self.format = FORMAT;
        self
    }
}

/// Reads `library.json` from `dir`.
pub fn load(dir: &Path) -> (SavedLibrary, Source) {
    let path = dir.join(LIBRARY_FILE);
    if !path.exists() {
        return (SavedLibrary::default(), Source::Fresh);
    }
    match files::read_json::<SavedLibrary>(&path, MAX_LIBRARY_FILE_BYTES) {
        Some(saved) if saved.format <= FORMAT => (saved.sanitized(), Source::Saved),
        _ => (SavedLibrary::default(), Source::Unreadable),
    }
}

/// Writes `library.json` in `dir` whole (mode 0600).
pub fn save(dir: &Path, saved: &SavedLibrary) -> std::io::Result<()> {
    let saved = SavedLibrary {
        format: FORMAT,
        ..saved.clone()
    };
    let bytes = serde_json::to_vec(&saved).map_err(std::io::Error::other)?;
    files::write_private(&dir.join(LIBRARY_FILE), &bytes)
}

#[cfg(test)]
mod tests {
    use zephium_sync::library::{LibSpace, Library, Op};

    use super::*;

    fn space(id: &str) -> LibSpace {
        LibSpace {
            id: id.into(),
            name: "Work".into(),
            look: Default::default(),
            essentials: Vec::new(),
            pinned: Vec::new(),
        }
    }

    #[test]
    fn a_saved_library_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = SavedLibrary {
            current_space: Some("s1".into()),
            tabs: vec![SavedTabPlace {
                url: "https://a.test/".into(),
                space: Some("s1".into()),
                item: None,
            }],
            last_exchange_at: Some(5),
            ..SavedLibrary::default()
        };
        saved.library.confirmed = Library {
            spaces: vec![space("s1")],
            ..Library::default()
        };
        saved.library.version = Some("v1".into());
        save(dir.path(), &saved).unwrap();
        let (loaded, source) = load(dir.path());
        assert_eq!(source, Source::Saved);
        assert_eq!(
            loaded,
            SavedLibrary {
                format: FORMAT,
                ..saved
            }
        );
    }

    #[test]
    fn no_file_is_fresh_and_a_bad_or_newer_file_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), (SavedLibrary::default(), Source::Fresh));
        let path = dir.path().join(LIBRARY_FILE);
        for bytes in [&b"{not json"[..], br#"{"format":99}"#] {
            files::write_private(&path, bytes).unwrap();
            assert_eq!(
                load(dir.path()),
                (SavedLibrary::default(), Source::Unreadable)
            );
        }
    }

    #[test]
    fn a_saved_file_that_breaks_a_bound_keeps_only_what_holds() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = SavedLibrary::default();
        // Two spaces with one id: the document is refused, the version too.
        saved.library.confirmed.spaces = vec![space("s1"), space("s1")];
        saved.library.version = Some("v1".into());
        saved.library.queue = vec![
            QueuedOp {
                id: "q1".into(),
                op: Op::SpaceDelete { id: "s1".into() },
            },
            QueuedOp {
                id: "bad id".into(),
                op: Op::SpaceDelete { id: "s1".into() },
            },
        ];
        saved.tabs = vec![SavedTabPlace {
            url: "https://a.test/".into(),
            space: Some("x".repeat(500)),
            item: Some(String::new()),
        }];
        save(dir.path(), &saved).unwrap();
        let (loaded, _) = load(dir.path());
        assert!(loaded.library.confirmed.spaces.is_empty());
        assert_eq!(loaded.library.version, None);
        assert_eq!(loaded.library.queue.len(), 1);
        assert_eq!(loaded.tabs[0].space, None);
        assert_eq!(loaded.tabs[0].item, None);
    }
}
