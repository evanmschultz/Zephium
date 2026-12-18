//! The paired applets, kept in `applets/applets.json` under the app's data
//! folder (Application Support on iOS: in the device backup, never in Caches
//! or tmp), mode 0600 since it holds each device secret. Each applet's own
//! files live in `applets/<name>/`; removing the applet removes that folder,
//! and nothing else ever does.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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
    use crate::applet::link::tests::{link_text, sample};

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
