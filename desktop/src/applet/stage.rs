//! The applet stage the Mac keeps across launches: which applet was open
//! and how much of the window it took. It lives in `applets/stage.json`,
//! the desktop's applet folder, never in the browser's session, so the
//! browser's own restore knows nothing of applets. Plain data, tested on any
//! host; anything odd in the file reads as no applet open.

use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::rules;

/// The file's name inside the applet folder. Applet folders are named by
/// applet names, which hold no dot, so it never meets one.
pub(super) const FILE: &str = "stage.json";
/// The file, at most; a larger one is not read.
const MAX_BYTES: u64 = 4096;

/// How much of the window the open applet takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Stage {
    #[default]
    None,
    Whole,
    /// Beside the pages, at the right edge when `right`, `ratio` of the
    /// content width.
    Side {
        right: bool,
        ratio: f64,
    },
}

/// What is kept: the applet open, if any, and its stage.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Saved {
    pub(super) applet: Option<String>,
    pub(super) stage: Stage,
}

impl Saved {
    /// Applet `name` takes the whole window.
    pub(super) fn whole(name: &str) -> Self {
        Self {
            applet: Some(name.to_owned()),
            stage: Stage::Whole,
        }
    }

    /// Applet `name` stands beside the pages.
    pub(super) fn side(name: &str, right: bool, ratio: f64) -> Self {
        Self {
            applet: Some(name.to_owned()),
            stage: Stage::Side { right, ratio },
        }
    }

    /// The pages have the window.
    pub(super) fn closed() -> Self {
        Self::default()
    }

    /// The edge and share applet `name` was kept beside the pages at.
    pub(super) fn beside(&self, name: &str) -> Option<(bool, f64)> {
        match self.stage {
            Stage::Side { right, ratio } if self.applet.as_deref() == Some(name) => {
                Some((right, ratio))
            }
            _ => None,
        }
    }

    fn valid(&self) -> bool {
        match (&self.applet, self.stage) {
            (None, Stage::None) => true,
            (Some(name), Stage::Whole) => rules::check_name(name).is_ok(),
            (Some(name), Stage::Side { ratio, .. }) => {
                rules::check_name(name).is_ok() && ratio.is_finite() && ratio > 0.0 && ratio < 1.0
            }
            _ => false,
        }
    }

    /// The kept bytes: nothing open when they are too many, not JSON, or
    /// name an applet the rules refuse.
    pub(super) fn parse(bytes: &[u8]) -> Self {
        if bytes.len() as u64 > MAX_BYTES {
            return Self::closed();
        }
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(Self::valid)
            .unwrap_or_default()
    }

    /// The applet to open again at launch: the one kept open, while it is
    /// still paired.
    pub(super) fn resume(&self, paired: impl Fn(&str) -> bool) -> Option<&str> {
        self.applet
            .as_deref()
            .filter(|name| self.stage != Stage::None && paired(name))
    }

    /// What `dir`, the applet folder, keeps.
    pub(super) fn read(dir: &Path) -> Self {
        let path = dir.join(FILE);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() <= MAX_BYTES => {
                std::fs::read(&path).map_or_else(|_| Self::closed(), |bytes| Self::parse(&bytes))
            }
            _ => Self::closed(),
        }
    }

    /// Keeps `self` in `dir`: written beside the file, then moved over it,
    /// so a crash leaves the old stage or the new one, never half of one.
    pub(super) fn write(&self, dir: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        std::fs::create_dir_all(dir)?;
        let next = dir.join(format!("{FILE}.next"));
        let mut out = std::fs::File::create(&next)?;
        out.write_all(&bytes)?;
        out.sync_all()?;
        drop(out);
        std::fs::rename(&next, dir.join(FILE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_stage_reads_back_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Saved::read(dir.path()), Saved::closed(), "no file yet");
        Saved::whole("lara").write(dir.path()).unwrap();
        assert_eq!(Saved::read(dir.path()), Saved::whole("lara"));
        let side = Saved {
            applet: Some("lara".into()),
            stage: Stage::Side {
                right: true,
                ratio: 0.4,
            },
        };
        side.write(dir.path()).unwrap();
        assert_eq!(Saved::read(dir.path()), side);
        Saved::closed().write(dir.path()).unwrap();
        assert_eq!(Saved::read(dir.path()), Saved::closed());
        assert!(!dir.path().join(format!("{FILE}.next")).exists());
    }

    #[test]
    fn anything_odd_in_the_file_reads_as_no_applet_open() {
        let cases: [(&str, &[u8]); 9] = [
            ("empty", b""),
            ("not json", b"lara"),
            (
                "a name the rules refuse",
                br#"{"applet":"../x","stage":{"kind":"whole"}}"#,
            ),
            (
                "an upper-case name",
                br#"{"applet":"Lara","stage":{"kind":"whole"}}"#,
            ),
            (
                "an applet with no stage",
                br#"{"applet":"lara","stage":{"kind":"none"}}"#,
            ),
            (
                "a stage with no applet",
                br#"{"applet":null,"stage":{"kind":"whole"}}"#,
            ),
            (
                "an unknown stage",
                br#"{"applet":"lara","stage":{"kind":"half"}}"#,
            ),
            (
                "a ratio out of bounds",
                br#"{"applet":"lara","stage":{"kind":"side","right":true,"ratio":1.5}}"#,
            ),
            ("missing fields", br#"{"applet":"lara"}"#),
        ];
        for (what, bytes) in cases {
            assert_eq!(Saved::parse(bytes), Saved::closed(), "{what}");
        }
        let mut long = br#"{"applet":"lara","stage":{"kind":"whole"}}"#.to_vec();
        long.extend(std::iter::repeat_n(b' ', MAX_BYTES as usize));
        assert_eq!(Saved::parse(&long), Saved::closed(), "too long");
        assert_eq!(
            Saved::parse(br#"{"applet":"lara","stage":{"kind":"whole"}}"#),
            Saved::whole("lara")
        );
    }

    #[test]
    fn only_a_kept_open_applet_that_is_still_paired_opens_again() {
        let paired = |name: &str| name == "lara";
        assert_eq!(Saved::whole("lara").resume(paired), Some("lara"));
        assert_eq!(Saved::whole("notes").resume(paired), None, "removed since");
        assert_eq!(Saved::closed().resume(paired), None);
        let side = Saved::side("lara", true, 0.3);
        assert_eq!(side.resume(paired), Some("lara"));
        assert_eq!(side.beside("lara"), Some((true, 0.3)));
        assert_eq!(side.beside("notes"), None);
        assert_eq!(Saved::whole("lara").beside("lara"), None);
    }
}
