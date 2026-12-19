//! The paired applets, kept in `applets/applets.json` under the app's data
//! folder (Application Support on iOS: in the device backup, never in Caches
//! or tmp), mode 0600 since it holds each device secret. Each applet's own
//! files live in `applets/<name>/`; removing the applet removes that folder,
//! and nothing else ever does.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use super::link::{is_applet_name, AppletLink, Base, Secret};
use crate::files;

/// The folder under the app's data folder.
pub const APPLETS_DIR: &str = "applets";
const REGISTRY_FILE: &str = "applets.json";
const MAX_REGISTRY_BYTES: u64 = 256 * 1024;
/// Most applets paired at once.
pub const MAX_APPLETS: usize = 16;

/// Where one applet's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppletPaths {
    root: PathBuf,
}

impl AppletPaths {
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The change log, blob index, local values and sync state.
    pub fn database(&self) -> PathBuf {
        self.root.join("log.sqlite")
    }

    /// Blob files, by hash.
    pub fn blobs(&self) -> PathBuf {
        self.root.join("blobs")
    }

    /// The applet's own files (its page), as fetched.
    pub fn copy(&self) -> PathBuf {
        self.root.join("copy")
    }
}

/// One paired applet as kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Kept {
    name: String,
    base: String,
    device: String,
    secret: String,
    /// Epoch milliseconds.
    paired_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptFile {
    v: u32,
    applets: Vec<Kept>,
}

/// A paired applet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub link: AppletLink,
    pub paired_at: u64,
}

/// Why the registry could not change.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("the list of applets cannot be read; nothing was changed")]
    Unreadable,
    #[error("at most {MAX_APPLETS} applets can be added")]
    Full,
    #[error("the list of applets could not be saved: {0}")]
    Io(#[from] io::Error),
}

/// The paired applets of one data folder.
#[derive(Debug, Clone)]
pub struct Registry {
    dir: PathBuf,
}

impl Registry {
    /// `data_dir` is the app's data folder.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join(APPLETS_DIR),
        }
    }

    pub fn paths(&self, name: &str) -> Option<AppletPaths> {
        is_applet_name(name).then(|| AppletPaths {
            root: self.dir.join(name),
        })
    }

    fn file(&self) -> PathBuf {
        self.dir.join(REGISTRY_FILE)
    }

    /// The kept list. A file that exists and does not read is an error,
    /// never an empty list: that would forget every pairing.
    fn read(&self) -> Result<KeptFile, RegistryError> {
        let path = self.file();
        if !path.exists() {
            return Ok(KeptFile {
                v: 1,
                applets: Vec::new(),
            });
        }
        let kept: KeptFile =
            files::read_json(&path, MAX_REGISTRY_BYTES).ok_or(RegistryError::Unreadable)?;
        if kept.v != 1 {
            return Err(RegistryError::Unreadable);
        }
        Ok(kept)
    }

    fn save(&self, kept: &KeptFile) -> Result<(), RegistryError> {
        files::create_private_dir(&self.dir)?;
        let bytes = serde_json::to_vec_pretty(kept).map_err(io::Error::other)?;
        files::write_private(&self.file(), &bytes)?;
        Ok(())
    }

    /// Every paired applet whose entry reads, by name.
    pub fn list(&self) -> Vec<Paired> {
        let Ok(kept) = self.read() else {
            return Vec::new();
        };
        let mut list: Vec<Paired> = kept.applets.iter().filter_map(paired_of).collect();
        list.sort_by(|a, b| a.link.name.cmp(&b.link.name));
        list
    }

    /// The name of every kept pairing, even one whose entry does not read,
    /// or an error when the list itself does not read. What removes things
    /// that are not here must use this, never [`Self::list`], which reads a
    /// damaged list as empty.
    pub fn names(&self) -> Result<Vec<String>, RegistryError> {
        Ok(self.read()?.applets.into_iter().map(|k| k.name).collect())
    }

    pub fn get(&self, name: &str) -> Option<Paired> {
        self.list().into_iter().find(|p| p.link.name == name)
    }

    /// Keeps a pairing, replacing one of the same name. The applet's data
    /// folder is untouched.
    pub fn pair(&self, link: &AppletLink, now_ms: u64) -> Result<(), RegistryError> {
        let mut kept = self.read()?;
        kept.applets.retain(|k| k.name != link.name);
        if kept.applets.len() >= MAX_APPLETS {
            return Err(RegistryError::Full);
        }
        kept.applets.push(Kept {
            name: link.name.clone(),
            base: link.base.origin(),
            device: link.device.clone(),
            secret: link.secret.encoded(),
            paired_at: now_ms,
        });
        self.save(&kept)
    }

    /// Forgets the pairing, then removes every file of the applet: its log,
    /// blobs, values and page. The only way an applet's data goes.
    pub fn remove(&self, name: &str) -> Result<(), RegistryError> {
        let Some(paths) = self.paths(name) else {
            return Ok(());
        };
        let mut kept = self.read()?;
        let before = kept.applets.len();
        kept.applets.retain(|k| k.name != name);
        if kept.applets.len() != before {
            self.save(&kept)?;
        }
        match fs::remove_dir_all(paths.root()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

/// The applets opened now, by name, beside the registry they come from.
/// Opening one, keeping a pairing and removing one take the same lock, so
/// a call that races a removal never opens the removed applet's folder
/// again and keeps it: that store would write to deleted files.
pub struct Opened<T> {
    registry: Registry,
    open: Mutex<HashMap<String, Arc<T>>>,
}

impl<T> Opened<T> {
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            open: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<T>>> {
        self.open
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// The opened applet `name`; `open` makes it from its pairing and its
    /// folder when it is not open yet, and only while it is paired.
    pub fn get_or_open(
        &self,
        name: &str,
        open: impl FnOnce(Paired, AppletPaths) -> Result<T, String>,
    ) -> Result<Arc<T>, String> {
        let mut opened = self.lock();
        if let Some(applet) = opened.get(name) {
            return Ok(applet.clone());
        }
        let paired = self
            .registry
            .get(name)
            .ok_or_else(|| format!("the applet {name} is not added"))?;
        let paths = self.registry.paths(name).ok_or("not an applet name")?;
        let applet = Arc::new(open(paired, paths)?);
        opened.insert(name.to_owned(), applet.clone());
        Ok(applet)
    }

    /// Keeps a pairing (see [`Registry::pair`]); returns the one it replaced.
    pub fn pair(&self, link: &AppletLink, now_ms: u64) -> Result<Option<Paired>, RegistryError> {
        let _opened = self.lock();
        let before = self.registry.get(&link.name);
        self.registry.pair(link, now_ms)?;
        Ok(before)
    }

    /// Forgets the pairing, removes the applet's folder (see
    /// [`Registry::remove`]) and closes it, as one step.
    pub fn remove(&self, name: &str) -> Result<(), RegistryError> {
        let mut opened = self.lock();
        let removed = self.registry.remove(name);
        opened.remove(name);
        removed
    }

    #[cfg(test)]
    fn is_open(&self, name: &str) -> bool {
        self.lock().contains_key(name)
    }
}

fn paired_of(kept: &Kept) -> Option<Paired> {
    if !is_applet_name(&kept.name) {
        return None;
    }
    Some(Paired {
        link: AppletLink {
            name: kept.name.clone(),
            base: Base::parse(&kept.base).ok()?,
            device: kept.device.clone(),
            secret: Secret::decode(&kept.secret)?,
        },
        paired_at: kept.paired_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::tests::{link_text, sample};

    #[test]
    fn a_pairing_is_kept_private_and_replaced_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        assert!(registry.list().is_empty());
        let link = sample();
        registry.pair(&link, 5).unwrap();
        assert_eq!(
            registry.get("lara"),
            Some(Paired {
                link: link.clone(),
                paired_at: 5
            })
        );
        let moved =
            AppletLink::parse(&link_text("lara", "https://other.tail2.ts.net:8443")).unwrap();
        registry.pair(&moved, 9).unwrap();
        let list = registry.list();
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].link.base.origin(),
            "https://other.tail2.ts.net:8443"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(registry.file()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_removal_racing_an_open_never_keeps_the_removed_applet_open() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        registry.pair(&sample(), 1).unwrap();
        let opened = Arc::new(Opened::<PathBuf>::new(registry.clone()));
        let (opening_tx, opening_rx) = mpsc::channel();
        let (removed_tx, removed_rx) = mpsc::channel::<()>();
        let opener = {
            let opened = opened.clone();
            std::thread::spawn(move || {
                opened.get_or_open("lara", |_, paths| {
                    opening_tx.send(()).unwrap();
                    // A slow open: the removal runs now, or waits for it.
                    let _ = removed_rx.recv_timeout(Duration::from_millis(300));
                    Ok(paths.root().to_owned())
                })
            })
        };
        opening_rx.recv().unwrap();
        let remover = {
            let opened = opened.clone();
            std::thread::spawn(move || {
                opened.remove("lara").unwrap();
                let _ = removed_tx.send(());
            })
        };
        remover.join().unwrap();
        let _ = opener.join().unwrap();
        assert!(!opened.is_open("lara"));
        assert!(registry.get("lara").is_none());
        assert!(opened
            .get_or_open("lara", |_, _| Ok(PathBuf::new()))
            .is_err());
        // Paired again, it opens afresh.
        assert_eq!(opened.pair(&sample(), 2).unwrap(), None);
        opened
            .get_or_open("lara", |_, paths| Ok(paths.root().to_owned()))
            .unwrap();
        assert!(opened.is_open("lara"));
        assert!(opened.pair(&sample(), 3).unwrap().is_some());
    }

    #[test]
    fn an_unreadable_list_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        registry.pair(&sample(), 1).unwrap();
        fs::write(registry.file(), b"{ not json").unwrap();
        assert!(matches!(
            registry.pair(&sample(), 2),
            Err(RegistryError::Unreadable)
        ));
        assert_eq!(fs::read(registry.file()).unwrap(), b"{ not json");
    }

    #[test]
    fn names_refuse_a_list_that_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        assert_eq!(registry.names().unwrap(), Vec::<String>::new());
        registry.pair(&sample(), 1).unwrap();
        assert_eq!(registry.names().unwrap(), vec![sample().name]);
        fs::write(registry.file(), b"{ not json").unwrap();
        assert!(registry.list().is_empty());
        assert!(matches!(registry.names(), Err(RegistryError::Unreadable)));
    }

    #[test]
    fn data_lives_under_the_data_folder_and_remove_takes_it_all() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        registry.pair(&sample(), 1).unwrap();
        let paths = registry.paths("lara").unwrap();
        assert!(paths.root().starts_with(dir.path().join(APPLETS_DIR)));
        for path in [paths.database(), paths.blobs(), paths.copy()] {
            assert!(path.starts_with(paths.root()));
        }
        fs::create_dir_all(paths.blobs()).unwrap();
        fs::write(paths.blobs().join("x"), b"1").unwrap();
        registry.remove("lara").unwrap();
        assert!(registry.list().is_empty());
        assert!(!paths.root().exists());
        assert!(registry.paths("../x").is_none());
    }
}
