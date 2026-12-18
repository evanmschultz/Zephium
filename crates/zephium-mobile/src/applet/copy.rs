//! The applet's own files, kept on the device so it starts offline.
//!
//! `copy/<version>/<path>` holds one whole verified version and
//! `copy/current.json` names it with its manifest. An update fetches the
//! manifest; when its version differs it fetches every file into a new
//! folder (reusing a current file with the same hash), checks each against
//! its size and SHA-256, and only when all are there renames the folder into
//! place and then replaces `current.json` in one step. A start with no
//! network keeps the last good copy; nothing is served from a half-fetched
//! version.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::link::AppletLink;
use super::manifest::{
    Manifest, ManifestError, ENTRY, FILES_PREFIX, MANIFEST_PATH, MAX_FILE_BYTES, MAX_MANIFEST_BYTES,
};
use super::net::{Limits, NetError, Request, Transport};
use super::sha256_hex;
use crate::files;

const CURRENT: &str = "current.json";
const INCOMING: &str = ".incoming-";
/// Time for the manifest, and for each file.
const MANIFEST_TIME: Duration = Duration::from_secs(20);
const FILE_TIME: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CopyError {
    #[error("{0}")]
    Net(#[from] NetError),
    #[error("the applet's server answered {0} for its files")]
    Status(u16),
    #[error("{0}")]
    Manifest(#[from] ManifestError),
    #[error("the applet's file {0} does not match its manifest")]
    Mismatch(String),
    #[error("the applet's files could not be kept on this device: {0}")]
    Io(String),
}

impl From<io::Error> for CopyError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// What an update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    /// The server has the version kept already.
    Same(String),
    /// A new version is in place.
    New(String),
}

/// The kept copy of one applet.
#[derive(Debug, Clone)]
pub struct Copy {
    dir: PathBuf,
    name: String,
}

/// A file to serve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub bytes: Vec<u8>,
    pub media_type: String,
}

impl Copy {
    pub fn new(dir: &Path, name: &str) -> Self {
        Self {
            dir: dir.to_owned(),
            name: name.to_owned(),
        }
    }

    /// The manifest of the version in place, if one is.
    pub fn current(&self) -> Option<Manifest> {
        let bytes = files::read_bounded(&self.dir.join(CURRENT), MAX_MANIFEST_BYTES as u64)?;
        let manifest = Manifest::parse(&bytes, &self.name).ok()?;
        self.dir
            .join(&manifest.version)
            .is_dir()
            .then_some(manifest)
    }

    /// The file a page address path names (`/` is the entry), from the
    /// version in place. `None` when there is no copy or no such file.
    pub fn serve(&self, path: &str) -> Option<Served> {
        let manifest = self.current()?;
        let path = path.trim_start_matches('/');
        let path = if path.is_empty() { ENTRY } else { path };
        let file = manifest.file(path)?;
        let bytes = files::read_bounded(
            &self.dir.join(&manifest.version).join(&file.path),
            file.size,
        )?;
        (bytes.len() as u64 == file.size).then(|| Served {
            bytes,
            media_type: file.media_type.clone(),
        })
    }

    /// Fetches the server's version when it differs from the one in place.
    pub fn update(
        &self,
        link: &AppletLink,
        transport: &dyn Transport,
    ) -> Result<Updated, CopyError> {
        let bytes = get(
            link,
            transport,
            MANIFEST_PATH,
            MAX_MANIFEST_BYTES,
            MANIFEST_TIME,
        )?;
        let manifest = Manifest::parse(&bytes, &self.name)?;
        let current = self.current();
        if current
            .as_ref()
            .is_some_and(|c| c.version == manifest.version)
        {
            return Ok(Updated::Same(manifest.version));
        }
        files::create_private_dir(&self.dir)?;
        let incoming = self
            .dir
            .join(format!("{INCOMING}{}", super::wire::new_uuid()));
        let result = self.fetch_into(link, transport, &manifest, current.as_ref(), &incoming);
        if let Err(error) = result {
            let _ = fs::remove_dir_all(&incoming);
            return Err(error);
        }
        let target = self.dir.join(&manifest.version);
        if target.exists() {
            // A folder of this version that is not in place: never served.
            fs::remove_dir_all(&target)?;
        }
        fs::rename(&incoming, &target)?;
        files::write_private(
            &self.dir.join(CURRENT),
            manifest.to_json(&self.name).to_string().as_bytes(),
        )?;
        self.sweep(&manifest.version);
        Ok(Updated::New(manifest.version))
    }

    fn fetch_into(
        &self,
        link: &AppletLink,
        transport: &dyn Transport,
        manifest: &Manifest,
        current: Option<&Manifest>,
        incoming: &Path,
    ) -> Result<(), CopyError> {
        for file in &manifest.files {
            let kept = current.and_then(|c| {
                let old = c.file(&file.path).filter(|old| old.sha256 == file.sha256)?;
                files::read_bounded(&self.dir.join(&c.version).join(&old.path), old.size)
            });
            let bytes = match kept {
                Some(bytes) if sha256_hex(&bytes) == file.sha256 => bytes,
                _ => {
                    let path = format!("{FILES_PREFIX}{}", file.path);
                    get(
                        link,
                        transport,
                        &path,
                        (file.size.min(MAX_FILE_BYTES)) as usize,
                        FILE_TIME,
                    )?
                }
            };
            if bytes.len() as u64 != file.size || sha256_hex(&bytes) != file.sha256 {
                return Err(CopyError::Mismatch(file.path.clone()));
            }
            let path = incoming.join(&file.path);
            if let Some(parent) = path.parent() {
                files::create_private_dir(parent)?;
            }
            let mut out = fs::File::create(&path)?;
            out.write_all(&bytes)?;
            out.sync_all()?;
        }
        Ok(())
    }

    /// Removes versions not in place and folders an update left.
    fn sweep(&self, keep: &str) {
        let Ok(list) = fs::read_dir(&self.dir) else {
            return;
        };
        for item in list.flatten() {
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name != keep && item.path().is_dir() {
                let _ = fs::remove_dir_all(item.path());
            }
        }
    }
}

/// An unsigned GET of one of the applet's files.
fn get(
    link: &AppletLink,
    transport: &dyn Transport,
    target: &str,
    max: usize,
    time: Duration,
) -> Result<Vec<u8>, CopyError> {
    let request = Request {
        method: "GET".into(),
        target: target.to_owned(),
        headers: Vec::new(),
        body: Vec::new(),
    };
    let limits = Limits {
        max_response_bytes: max,
        deadline: time,
    };
    let response = transport.send(&link.base, &request, limits)?;
    if response.status != 200 {
        return Err(CopyError::Status(response.status));
    }
    Ok(response.body)
}

/// The page shown at `applet://<name>/` when no copy is kept and none
/// could be fetched.
pub fn offline_page(name: &str, why: &str) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
<title>{name} is not here yet</title>\
<style>body{{font:17px/1.5 -apple-system,system-ui,sans-serif;margin:0;padding:12vh 8vw;color:#1c1c1e;background:#fff}}\
@media (prefers-color-scheme: dark){{body{{color:#f2f2f7;background:#000}}}}h1{{font-size:1.5rem;margin:0 0 .5em}}p{{max-width:34em}}</style>\
</head><body><main><h1>{name} is not on this device yet</h1>\
<p>Zephium keeps a copy of {name} so it opens without a network. It has not fetched one yet.</p>\
<p>Turn on Tailscale and make sure the server on your Mac is running, then reload this page.</p>\
<p>Why: {why}</p></main></body></html>",
        name = escape(name),
        why = escape(why),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::applet::fake_server::FakeServer;
    use crate::applet::link::tests::sample;

    #[test]
    fn the_first_fetch_puts_a_whole_verified_version_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let server = FakeServer::new();
        server.set_applet(&[("index.html", b"<p>one</p>"), ("assets/a.js", b"1")]);
        let copy = Copy::new(dir.path(), "lara");
        assert!(copy.serve("/").is_none());
        let first = copy.update(&sample(), &server).unwrap();
        assert!(matches!(first, Updated::New(_)));
        assert_eq!(copy.serve("/").unwrap().bytes, b"<p>one</p>");
        assert_eq!(
            copy.serve("/assets/a.js").unwrap().media_type,
            "text/javascript; charset=utf-8"
        );
        assert!(copy.serve("/../current.json").is_none());
        assert!(copy.serve("/missing.js").is_none());
        assert!(matches!(
            copy.update(&sample(), &server).unwrap(),
            Updated::Same(_)
        ));
    }

    #[test]
    fn a_bad_or_cut_update_keeps_the_last_good_copy() {
        let dir = tempfile::tempdir().unwrap();
        let server = FakeServer::new();
        server.set_applet(&[("index.html", b"<p>one</p>")]);
        let copy = Copy::new(dir.path(), "lara");
        copy.update(&sample(), &server).unwrap();
        server.set_applet(&[("index.html", b"<p>two</p>"), ("b.js", b"2")]);
        server.corrupt_file("b.js");
        assert!(matches!(
            copy.update(&sample(), &server),
            Err(CopyError::Mismatch(_))
        ));
        assert_eq!(copy.serve("/").unwrap().bytes, b"<p>one</p>");
        server.set_offline(true);
        assert!(matches!(
            copy.update(&sample(), &server),
            Err(CopyError::Net(_))
        ));
        assert_eq!(copy.serve("/").unwrap().bytes, b"<p>one</p>");
        // Only the version in place and its pointer are left.
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        server.set_offline(false);
        server.set_applet(&[("index.html", b"<p>two</p>"), ("b.js", b"2")]);
        assert!(matches!(
            copy.update(&sample(), &server).unwrap(),
            Updated::New(_)
        ));
        assert_eq!(copy.serve("/").unwrap().bytes, b"<p>two</p>");
    }

    #[test]
    fn the_offline_page_says_why_in_plain_text() {
        let page = offline_page("lara", "<b>offline</b>");
        assert!(page.contains("lara is not on this device yet"));
        assert!(page.contains("&lt;b&gt;offline&lt;/b&gt;"));
        assert!(page.contains("default-src 'none'"));
    }
}
