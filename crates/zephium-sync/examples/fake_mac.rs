//! A stand-in Mac for trying a phone against the real sync server, never
//! against Zephium itself: the server on a loopback address, a fresh store
//! in a folder of its own, and a library held in memory instead of a live
//! browser. Its spaces, Essentials and open tabs are the Mac's; what devices
//! change in them is written to `fake-mac.json` in the folder after each
//! change, so a check can read what "the Mac" now has.
//!
//! ```sh
//! cargo run -p zephium-sync --example fake_mac -- DIR 127.0.0.1:47900
//! cargo run -p zephium-sync -- --data-dir DIR pair --name iphone --ip 127.0.0.1 --port 47900
//! # the phone pastes the link and asks; then
//! cargo run -p zephium-sync -- --data-dir DIR approve iphone
//! ```
//!
//! macOS only, as the server is.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    match mac::run(std::env::args().skip(1).collect()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("fake_mac: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("fake_mac: the sync server runs only on macOS");
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, PoisonError};

    use zephium_core::ids::{ProfileId, SpaceId};
    use zephium_core::ports::store::{SessionLoad, Store};
    use zephium_core::profiles::ProfileKind;
    use zephium_core::session::{PersistedProfile, PersistedSpace, SessionState};
    use zephium_core::spaces::{SpaceIcon, SpaceLook};
    use zephium_sync::library::{
        self, Applied, HostError, HostView, LibItem, LibSpace, Library, LibraryHost, Op, OpenTab,
    };
    use zephium_sync::presence::PresenceTab;

    /// What "the Mac" has now, written after every change.
    const STATE_FILE: &str = "fake-mac.json";

    struct FakeHost {
        state: Mutex<(Library, Vec<OpenTab>)>,
        file: PathBuf,
    }

    impl FakeHost {
        fn write(&self, library: &Library, open: &[OpenTab]) {
            let tabs: Vec<_> = open
                .iter()
                .map(|tab| serde_json::json!({"space": tab.space, "url": tab.item.url}))
                .collect();
            let body = serde_json::json!({"library": library, "open": tabs});
            if let Err(error) = std::fs::write(&self.file, body.to_string()) {
                eprintln!("fake_mac: {} not written: {error}", self.file.display());
            }
        }
    }

    impl LibraryHost for FakeHost {
        fn read(&self) -> Result<HostView, HostError> {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(HostView {
                name: "Studio Mac".into(),
                spaces: state.0.spaces.clone(),
                tabs: state
                    .1
                    .iter()
                    .enumerate()
                    .map(|(at, tab)| PresenceTab {
                        url: tab.item.url.clone(),
                        title: tab.item.title.clone(),
                        space: Some(tab.space.clone()),
                        active: at == 0,
                    })
                    .collect(),
            })
        }

        fn apply(&self, op: &Op, careful: bool) -> Result<Applied, HostError> {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let (library, open) = &mut *state;
            let applied = library::apply(library, op, careful, Some(open));
            println!("applied {op:?}: {:?}", applied.outcome);
            self.write(library, open);
            Ok(applied)
        }

        fn preview(&self, op: &Op, careful: bool) -> Result<Applied, HostError> {
            let (mut library, mut open) = self
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            Ok(library::apply(&mut library, op, careful, Some(&mut open)))
        }

        fn devices_changed(&self) {
            println!("a device changed");
        }
    }

    fn item(n: u32, url: &str, title: &str) -> LibItem {
        LibItem {
            id: format!("01JG{n:022}"),
            url: url.into(),
            title: title.into(),
            folder: None,
        }
    }

    fn look(symbol: u8, color: u8) -> SpaceLook {
        SpaceLook {
            icon: Some(SpaceIcon::Symbol(symbol)),
            color,
            theme: None,
        }
    }

    /// Two spaces with Essentials and a kept tab, and tabs open in both.
    fn seed() -> (Library, Vec<OpenTab>) {
        let work = format!("01JG{:022}", 1);
        let home = format!("01JG{:022}", 2);
        let library = Library {
            spaces: vec![
                LibSpace {
                    id: work.clone(),
                    name: "Work".into(),
                    look: look(1, 1),
                    essentials: vec![
                        item(11, "https://mail.example.com/", "Mail"),
                        item(12, "https://calendar.example.com/", "Calendar"),
                    ],
                    pinned: vec![item(13, "https://wiki.example.com/", "Team wiki")],
                },
                LibSpace {
                    id: home.clone(),
                    name: "Home".into(),
                    look: look(2, 5),
                    essentials: vec![item(21, "https://news.example.com/", "News")],
                    pinned: Vec::new(),
                },
            ],
            ..Library::default()
        };
        let open = vec![
            OpenTab {
                space: work.clone(),
                item: item(31, "https://example.com/plan", "Quarter plan"),
            },
            OpenTab {
                space: work,
                item: item(32, "https://example.org/notes", "Meeting notes"),
            },
            OpenTab {
                space: home,
                item: item(33, "https://example.net/soup", "Soup recipe"),
            },
        ];
        (library, open)
    }

    /// One default profile with one space, as a first run of the browser makes.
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
                look: SpaceLook::default(),
            }],
            active_space: Some(space),
            ..SessionState::default()
        }
    }

    fn open_store(dir: &Path) -> Result<zephium_sync::SharedStore, String> {
        let store = zephium_store::SqliteStore::open(dir).map_err(|e| e.to_string())?;
        if matches!(store.load_session(), SessionLoad::Absent) {
            store.save_session(first_session());
            if !store.flush() {
                return Err("the new store could not save its first profile".into());
            }
        }
        Ok(Arc::new(store))
    }

    pub(super) fn run(args: Vec<String>) -> Result<(), String> {
        let [dir, addr] = args.as_slice() else {
            return Err("usage: fake_mac DIR 127.0.0.1:PORT (a folder no Zephium uses)".into());
        };
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let addr = addr.parse().map_err(|_| format!("bad address {addr}"))?;
        let store = open_store(&dir)?;
        let (library, open) = seed();
        let host = Arc::new(FakeHost {
            state: Mutex::new((library, open)),
            file: dir.join(STATE_FILE),
        });
        {
            let state = host.state.lock().unwrap_or_else(PoisonError::into_inner);
            host.write(&state.0, &state.1);
        }
        let library: Arc<dyn LibraryHost> = host;
        let server =
            zephium_sync::server::serve_fixed_with_library(store, &dir, addr, Some(library))
                .map_err(|e| e.to_string())?;
        println!("listening on {}", server.local_addr());
        loop {
            std::thread::park();
        }
    }
}
