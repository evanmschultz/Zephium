//! The applet's manifest, `GET {base}/applet/manifest.json`, as lara-delat's
//! `validateManifest` reads it: `{ v: 1, name, version, entry: "index.html",
//! files: [{ path, sha256, size, type }] }`, exactly these keys. Each file is
//! then `GET {base}/applet/files/<path>`, checked against its size and hash.

use std::collections::HashSet;

use serde::Deserialize;

use super::is_sha256_hex;

/// Where the manifest and the files are on the applet's server.
pub const MANIFEST_PATH: &str = "/applet/manifest.json";
pub const FILES_PREFIX: &str = "/applet/files/";
/// The page every applet starts from.
pub const ENTRY: &str = "index.html";

/// Bounds of what the host keeps of one applet.
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_FILES: usize = 4096;
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const MAX_VERSION_CHARS: usize = 64;
const MAX_TYPE_CHARS: usize = 128;
const MAX_PATH_DEPTH: usize = 8;
const MAX_PART_CHARS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    /// The media type the page is served with.
    pub media_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("the applet's manifest is larger than 1 MB")]
    TooLarge,
    #[error("the applet's manifest does not read: {0}")]
    Shape(String),
    #[error("the manifest is version {0}, and this Zephium reads version 1")]
    Version(u64),
    #[error("the manifest is for another applet")]
    Name,
    #[error("the manifest's version is not 1 to 64 lower-case hex digits")]
    VersionText,
    #[error("the manifest's entry is not index.html, or index.html is not among its files")]
    Entry,
    #[error("the manifest names a file path that is not plain: {0}")]
    Path(String),
    #[error("the manifest lists {0} twice")]
    Twice(String),
    #[error("{0}: the hash is not 64 lower-case hex digits")]
    Hash(String),
    #[error("{0}: the media type is not plain")]
    Type(String),
    #[error("the applet is larger than this Zephium keeps")]
    Size,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    path: String,
    sha256: String,
    size: u64,
    #[serde(rename = "type")]
    media_type: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    v: u64,
    name: String,
    version: String,
    entry: String,
    files: Vec<RawFile>,
}

/// A relative path of plain parts: each starts with a letter, digit or `_`,
/// then letters, digits, `_`, `.` and `-`; no `..`; at most 8 deep.
pub fn is_applet_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    parts.len() <= MAX_PATH_DEPTH
        && parts.iter().all(|part| {
            let mut bytes = part.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
                && part.len() <= MAX_PART_CHARS
                && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
                && !part.contains("..")
        })
}

/// A media type safe to send as a header: `type/subtype` and simple
/// parameters such as `; charset=utf-8`.
fn is_media_type(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_TYPE_CHARS
        && text.contains('/')
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b'-' | b'+' | b'.' | b';' | b'=' | b' ' | b'_')
        })
}

/// 1 to 64 lower-case hex digits, as lara-delat makes it (16). The version
/// names a folder beside the applet's notes, so it can never be `.`, `..`
/// or any other name with a meaning of its own.
fn is_version(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_VERSION_CHARS
        && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Manifest {
    /// Reads and checks the manifest of applet `name`.
    pub fn parse(bytes: &[u8], name: &str) -> Result<Self, ManifestError> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let raw: RawManifest =
            serde_json::from_slice(bytes).map_err(|e| ManifestError::Shape(e.to_string()))?;
        if raw.v != 1 {
            return Err(ManifestError::Version(raw.v));
        }
        if raw.name != name {
            return Err(ManifestError::Name);
        }
        if !is_version(&raw.version) {
            return Err(ManifestError::VersionText);
        }
        if raw.entry != ENTRY {
            return Err(ManifestError::Entry);
        }
        if raw.files.len() > MAX_FILES {
            return Err(ManifestError::Size);
        }
        let mut seen = HashSet::new();
        let mut total = 0u64;
        let mut files = Vec::with_capacity(raw.files.len());
        for file in raw.files {
            if !is_applet_path(&file.path) {
                return Err(ManifestError::Path(file.path));
            }
            if !seen.insert(file.path.clone()) {
                return Err(ManifestError::Twice(file.path));
            }
            if !is_sha256_hex(&file.sha256) {
                return Err(ManifestError::Hash(file.path));
            }
            if !is_media_type(&file.media_type) {
                return Err(ManifestError::Type(file.path));
            }
            total = total.saturating_add(file.size);
            if file.size > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES {
                return Err(ManifestError::Size);
            }
            files.push(ManifestFile {
                path: file.path,
                sha256: file.sha256,
                size: file.size,
                media_type: file.media_type,
            });
        }
        if !seen.contains(ENTRY) {
            return Err(ManifestError::Entry);
        }
        Ok(Self {
            version: raw.version,
            files,
        })
    }

    pub fn file(&self, path: &str) -> Option<&ManifestFile> {
        self.files.iter().find(|f| f.path == path)
    }

    /// The manifest as the server wrote it, for keeping beside the files.
    pub fn to_json(&self, name: &str) -> serde_json::Value {
        serde_json::json!({
            "v": 1,
            "name": name,
            "version": self.version,
            "entry": ENTRY,
            "files": self.files.iter().map(|f| serde_json::json!({
                "path": f.path, "sha256": f.sha256, "size": f.size, "type": f.media_type,
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn manifest_json(files: &[(&str, &[u8], &str)]) -> serde_json::Value {
        json!({
            "v": 1, "name": "lara", "version": "0123456789abcdef", "entry": "index.html",
            "files": files.iter().map(|(path, bytes, kind)| json!({
                "path": path, "sha256": crate::applet::sha256_hex(bytes), "size": bytes.len(), "type": kind,
            })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn a_manifest_from_lara_reads() {
        let value = manifest_json(&[
            ("index.html", b"<p>hi</p>", "text/html; charset=utf-8"),
            ("assets/app.js", b"1", "text/javascript; charset=utf-8"),
        ]);
        let manifest = Manifest::parse(value.to_string().as_bytes(), "lara").unwrap();
        assert_eq!(manifest.version, "0123456789abcdef");
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(manifest.file("assets/app.js").unwrap().size, 1);
        let again = manifest.to_json("lara");
        assert_eq!(
            Manifest::parse(again.to_string().as_bytes(), "lara").unwrap(),
            manifest
        );
    }

    #[test]
    fn a_bad_manifest_is_refused() {
        let good = manifest_json(&[("index.html", b"x", "text/html")]);
        let with = |pointer: &str, value: serde_json::Value| {
            let mut v = good.clone();
            *v.pointer_mut(pointer).unwrap() = value;
            v
        };
        let cases: Vec<(serde_json::Value, &str)> = vec![
            (with("/v", json!(2)), "version 2"),
            (with("/name", json!("other")), "another applet"),
            (with("/version", json!("")), "version is not"),
            (with("/version", json!("a b")), "version is not"),
            (with("/version", json!("..")), "version is not"),
            (with("/version", json!(".")), "version is not"),
            (with("/version", json!("current.json")), "version is not"),
            (with("/version", json!(".incoming-x")), "version is not"),
            (with("/version", json!("ABCDEF")), "version is not"),
            (with("/version", json!("a".repeat(65))), "version is not"),
            (with("/entry", json!("main.html")), "entry"),
            (with("/files/0/path", json!("main.html")), "entry"),
            (with("/files/0/path", json!("../index.html")), "not plain"),
            (with("/files/0/path", json!("/index.html")), "not plain"),
            (with("/files/0/path", json!("a/.b")), "not plain"),
            (with("/files/0/path", json!("a/b..c")), "not plain"),
            (
                with("/files/0/path", json!("a/b/c/d/e/f/g/h/i")),
                "not plain",
            ),
            (with("/files/0/sha256", json!("ABC")), "hash"),
            (
                with("/files/0/type", json!("text/html\r\nx: y")),
                "media type",
            ),
            (with("/files/0/size", json!(MAX_FILE_BYTES + 1)), "larger"),
            (with("/files/0/size", json!(-1)), "does not read"),
            (json!({"v": 1}), "does not read"),
        ];
        for (value, want) in cases {
            let error = Manifest::parse(value.to_string().as_bytes(), "lara").unwrap_err();
            assert!(error.to_string().contains(want), "{value}: {error}");
        }
        let mut twice = good.clone();
        let first = twice["files"][0].clone();
        twice["files"].as_array_mut().unwrap().push(first);
        assert!(matches!(
            Manifest::parse(twice.to_string().as_bytes(), "lara"),
            Err(ManifestError::Twice(_))
        ));
        let mut extra = good.clone();
        extra["more"] = json!(1);
        assert!(Manifest::parse(extra.to_string().as_bytes(), "lara").is_err());
        assert_eq!(
            Manifest::parse(&vec![b' '; MAX_MANIFEST_BYTES + 1], "lara"),
            Err(ManifestError::TooLarge)
        );
    }

    #[test]
    fn applet_paths_are_plain() {
        for (path, ok) in [
            ("index.html", true),
            ("assets/app-1.js", true),
            ("_x/y.z", true),
            ("", false),
            ("a//b", false),
            (".env", false),
            ("a\\b", false),
            ("a%2fb", false),
        ] {
            assert_eq!(is_applet_path(path), ok, "{path}");
        }
    }
}
