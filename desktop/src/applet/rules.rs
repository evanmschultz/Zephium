//! The applet host's plain rules, tested on any host: how large a command's
//! input may be before the hub looks at it, where an applet view may sit in
//! the window, and which applet view shows.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// What a command from anywhere but the main window's chrome hears.
pub(super) const REFUSED: &str = "this window cannot change applets";
/// What a command hears when its work stopped for no reason it can name.
pub(super) const FAILED: &str = "that did not work; try again";

/// A pairing link, at most (`zephium_applet::link::MAX_LINK_BYTES`).
pub(super) const MAX_LINK_BYTES: usize = 2048;
/// An applet or connection name, at most (`link::MAX_NAME_CHARS`).
pub(super) const MAX_NAME_BYTES: usize = 32;
/// A connection base, at most (`connections::MAX_BASE_BYTES`).
pub(super) const MAX_BASE_BYTES: usize = 512;
/// A pasted key, at most (`connections::MAX_KEY_BYTES`), with room for the
/// space around it that the hub drops.
pub(super) const MAX_KEY_BYTES: usize = 4096;
const KEY_SPACE: usize = 256;

/// A link pasted in Settings is one line and not too long.
pub(super) fn check_link(link: &str) -> Result<(), String> {
    let link = link.trim();
    if link.is_empty() {
        return Err("paste the applet's link first".into());
    }
    if link.len() > MAX_LINK_BYTES || link.contains(['\n', '\r']) {
        return Err("this is not an applet link".into());
    }
    Ok(())
}

/// An applet name: a lower-case letter, then lower-case letters, digits or
/// hyphens, as `zephium_applet::link::is_applet_name`.
pub(super) fn check_name(name: &str) -> Result<(), String> {
    let mut bytes = name.bytes();
    let first = bytes.next().is_some_and(|b| b.is_ascii_lowercase());
    let rest = bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if first && rest && name.len() <= MAX_NAME_BYTES {
        Ok(())
    } else {
        Err("no applet has this name".into())
    }
}

/// A connection name to look up: short enough to compare.
pub(super) fn check_short(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        return Err("no connection has this name".into());
    }
    Ok(())
}

/// A connection to save: every part bounded; the hub checks what they say.
pub(super) fn check_connection(
    applet: &str,
    name: &str,
    base: &str,
    key: Option<&str>,
) -> Result<(), String> {
    check_name(applet)?;
    check_short(name)?;
    if base.trim().is_empty() || base.len() > MAX_BASE_BYTES {
        return Err("the address must be an https address of at most 512 characters".into());
    }
    if key.is_some_and(|key| key.len() > MAX_KEY_BYTES + KEY_SPACE) {
        return Err("the key must be at most 4096 characters".into());
    }
    Ok(())
}

/// Where an applet view sits: CSS px from the main window's top left.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, specta::Type, PartialEq)]
pub(crate) struct AppletRect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl AppletRect {
    /// The part of `self` inside a window `width` by `height`, or `None`
    /// when a number is not finite or less than a point is left: an applet
    /// never draws outside its window, nor as a sliver no one can reach.
    pub(crate) fn inside(self, width: f64, height: f64) -> Option<Self> {
        let all = [self.x, self.y, self.width, self.height, width, height];
        if !all.iter().all(|n| n.is_finite()) || self.width < 0.0 || self.height < 0.0 {
            return None;
        }
        let left = self.x.clamp(0.0, width);
        let top = self.y.clamp(0.0, height);
        let right = (self.x + self.width).clamp(0.0, width);
        let bottom = (self.y + self.height).clamp(0.0, height);
        let inside = Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        };
        (inside.width >= 1.0 && inside.height >= 1.0).then_some(inside)
    }
}

/// The bar the chrome draws over an applet beside the pages, in points: the
/// applet's name and its stage controls. The view starts under it.
pub(super) const SIDE_BAR: f64 = 44.0;
/// The applet's share beside the pages when none was kept.
pub(super) const SIDE_RATIO: f64 = 0.4;

impl AppletRect {
    /// The applet's strip beside the pages split into the chrome's bar on
    /// top and the view under it; `None` when the strip is too short to hold
    /// both.
    pub(crate) fn under_bar(self) -> Option<(Self, Self)> {
        let all = [self.x, self.y, self.width, self.height];
        if !all.iter().all(|n| n.is_finite()) || self.width < 1.0 || self.height < SIDE_BAR + 1.0 {
            return None;
        }
        let bar = Self {
            height: SIDE_BAR,
            ..self
        };
        let view = Self {
            y: self.y + SIDE_BAR,
            height: self.height - SIDE_BAR,
            ..self
        };
        Some((bar, view))
    }
}

/// A daily cap as Settings sends it: left out keeps the present one; else
/// a whole number from 0 (no cap) up to `max`.
pub(super) fn check_cap(cap: Option<f64>, max: u64) -> Result<Option<u64>, String> {
    let Some(cap) = cap else {
        return Ok(None);
    };
    // `max` is far below 2^53, so the float holds it exactly.
    if !cap.is_finite() || cap < 0.0 || cap.fract() != 0.0 || cap > max as f64 {
        return Err(format!(
            "a daily cap must be a whole number from 0 (no cap) to {max}"
        ));
    }
    Ok(Some(cap as u64))
}

/// The applet scheme (`zephium_applet::APPLET_SCHEME`, a macOS-only
/// dependency).
const APPLET_SCHEME: &str = "applet";

/// The highest daily caps (`zephium_applet::connections::usage`).
pub(super) const MAX_TOKEN_CAP: u64 = 1_000_000_000_000;
pub(super) const MAX_REQUEST_CAP: u64 = 10_000_000;

/// Entries a file picker may hand an applet page, at most.
pub(super) const MAX_PICKED: usize = 1024;

/// Whether a file picker opened by a frame of `origin` belongs to applet
/// `name`'s view: only its own `applet://<name>` origin may ask.
pub(super) fn picker_belongs(scheme: &str, host: &str, name: &str) -> bool {
    scheme == APPLET_SCHEME && host == name && check_name(name).is_ok()
}

/// Whether the person's pick may go back to the page: at least one entry,
/// one alone unless the input takes several, and never past the bound.
pub(super) fn pick_fits(count: usize, multiple: bool) -> bool {
    count > 0 && count <= MAX_PICKED && (multiple || count == 1)
}

/// Crashes of one view's page in a row, with no page finished between, after
/// which it is not loaded again until the person opens it again.
pub(super) const MAX_CRASHES: u8 = 3;

/// What the host must do to show an applet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Show {
    /// Make its view and load the applet.
    Make,
    /// Its page went away while hidden, or gave up after crashes: load it
    /// again in the view it has.
    Reload,
    /// Show the view as it is.
    Keep,
}

/// What the host must do when an applet's page process went away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Crash {
    /// It shows: load it again now.
    ReloadNow,
    /// It is hidden: load it again when it shows.
    ReloadLater,
    /// It crashed too often in a row: leave it until the person opens it.
    GiveUp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Life {
    crashes: u8,
    /// Its page is gone and must load again before it shows.
    stale: bool,
}

/// Which applet views exist and which one shows: one at a time.
#[derive(Debug, Default)]
pub(super) struct ViewBook {
    views: BTreeMap<String, Life>,
    shown: Option<String>,
}

impl ViewBook {
    pub(super) fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }

    /// Applet `name` is to show. Returns what to do for it and the applet
    /// to hide first, if another one shows.
    pub(super) fn open(&mut self, name: &str) -> (Show, Option<String>) {
        let hide = self.shown.take().filter(|shown| shown != name);
        self.shown = Some(name.to_owned());
        let show = match self.views.get_mut(name) {
            None => {
                self.views.insert(name.to_owned(), Life::default());
                Show::Make
            }
            Some(life) if life.stale => {
                // The person opens it: it gets a fresh run of tries.
                *life = Life::default();
                Show::Reload
            }
            Some(_) => Show::Keep,
        };
        (show, hide)
    }

    /// The view of `name` could not be made: it is not kept.
    pub(super) fn not_made(&mut self, name: &str) {
        self.views.remove(name);
        if self.shown.as_deref() == Some(name) {
            self.shown = None;
        }
    }

    /// Nothing shows now. Returns the applet to hide.
    pub(super) fn leave(&mut self) -> Option<String> {
        self.shown.take()
    }

    /// The page of `name` finished loading: its crash count starts over.
    pub(super) fn loaded(&mut self, name: &str) {
        if let Some(life) = self.views.get_mut(name) {
            life.crashes = 0;
        }
    }

    /// The page process of `name` went away.
    pub(super) fn crashed(&mut self, name: &str) -> Option<Crash> {
        let shows = self.shown.as_deref() == Some(name);
        let life = self.views.get_mut(name)?;
        life.crashes = life.crashes.saturating_add(1);
        if life.crashes >= MAX_CRASHES {
            life.stale = true;
            return Some(Crash::GiveUp);
        }
        if shows {
            Some(Crash::ReloadNow)
        } else {
            life.stale = true;
            Some(Crash::ReloadLater)
        }
    }

    /// Applet `name` is removed: its view goes. True when it had one.
    pub(super) fn remove(&mut self, name: &str) -> bool {
        if self.shown.as_deref() == Some(name) {
            self.shown = None;
        }
        self.views.remove(name).is_some()
    }
}

/// A piece of main-thread work a command waits for, at most a while: it
/// runs only if the command still waits, and once the command has given up
/// it never runs late. So an open the command already called failed cannot
/// show its applet afterwards with no band.
#[derive(Debug, Default)]
pub(super) struct Claim(AtomicU8);

const WAITING: u8 = 0;
const TAKEN: u8 = 1;
const DROPPED: u8 = 2;

impl Claim {
    /// The work starts: true if it may run, false if the command gave up.
    pub(super) fn take(&self) -> bool {
        self.0
            .compare_exchange(WAITING, TAKEN, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// The command stops waiting: true if the work will never run, false
    /// if it is running already (so its answer is still to come).
    pub(super) fn drop_unless_taken(&self) -> bool {
        self.0
            .compare_exchange(WAITING, DROPPED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            || self.0.load(Ordering::Acquire) == DROPPED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> AppletRect {
        AppletRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_view_stays_inside_its_window() {
        let cases = [
            (
                "inside",
                rect(10.0, 28.0, 300.0, 200.0),
                Some(rect(10.0, 28.0, 300.0, 200.0)),
            ),
            (
                "whole window",
                rect(0.0, 0.0, 800.0, 600.0),
                Some(rect(0.0, 0.0, 800.0, 600.0)),
            ),
            (
                "past the right and bottom",
                rect(700.0, 500.0, 300.0, 300.0),
                Some(rect(700.0, 500.0, 100.0, 100.0)),
            ),
            (
                "past the left and top",
                rect(-50.0, -20.0, 100.0, 100.0),
                Some(rect(0.0, 0.0, 50.0, 80.0)),
            ),
            ("wholly outside", rect(900.0, 0.0, 100.0, 100.0), None),
            ("a sliver", rect(0.0, 0.0, 0.5, 600.0), None),
            ("negative size", rect(0.0, 0.0, -10.0, 100.0), None),
            ("not a number", rect(f64::NAN, 0.0, 100.0, 100.0), None),
            ("endless", rect(0.0, 0.0, f64::INFINITY, 100.0), None),
        ];
        for (what, given, want) in cases {
            assert_eq!(given.inside(800.0, 600.0), want, "{what}");
        }
        assert_eq!(rect(0.0, 0.0, 10.0, 10.0).inside(f64::NAN, 600.0), None);
    }

    #[test]
    fn inputs_are_bounded_before_the_hub_reads_them() {
        assert!(check_link("zephium-applet://pair?v=1").is_ok());
        assert!(check_link("  ").is_err());
        assert!(check_link(&"a".repeat(MAX_LINK_BYTES + 1)).is_err());
        assert!(check_link("zephium-applet://pair?v=1\nmore").is_err());

        for good in ["lara", "a", "lara-2", &"a".repeat(MAX_NAME_BYTES)] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Lara",
            "-x",
            "1x",
            "la ra",
            "lära",
            "../x",
            &"a".repeat(MAX_NAME_BYTES + 1),
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }

        assert!(
            check_connection("lara", "openai", "https://api.openai.com/v1", Some("sk-1")).is_ok()
        );
        assert!(check_connection("lara", "openai", "https://api.openai.com/v1", None).is_ok());
        assert!(check_connection("Lara", "openai", "https://x", None).is_err());
        assert!(check_connection("lara", "", "https://x", None).is_err());
        assert!(check_connection("lara", "openai", " ", None).is_err());
        let long_base = format!("https://{}", "a".repeat(MAX_BASE_BYTES));
        assert!(check_connection("lara", "openai", &long_base, None).is_err());
        let long_key = "k".repeat(MAX_KEY_BYTES + KEY_SPACE + 1);
        assert!(check_connection("lara", "openai", "https://x", Some(&long_key)).is_err());
    }

    #[test]
    fn one_applet_shows_at_a_time_and_a_hidden_one_keeps_its_view() {
        let mut book = ViewBook::default();
        assert_eq!(book.open("lara"), (Show::Make, None));
        assert_eq!(book.shown(), Some("lara"));
        // Opening it again keeps the page as it is.
        assert_eq!(book.open("lara"), (Show::Keep, None));
        // Another applet hides the first; the first keeps its view.
        assert_eq!(book.open("notes"), (Show::Make, Some("lara".into())));
        assert_eq!(book.open("lara"), (Show::Keep, Some("notes".into())));
        assert_eq!(book.leave(), Some("lara".into()));
        assert_eq!(book.shown(), None);
        assert_eq!(book.leave(), None);
        assert_eq!(book.open("lara"), (Show::Keep, None));
    }

    #[test]
    fn a_crashed_page_loads_again_and_gives_up_after_three_in_a_row() {
        let mut book = ViewBook::default();
        assert_eq!(book.crashed("lara"), None);
        book.open("lara");
        assert_eq!(book.crashed("lara"), Some(Crash::ReloadNow));
        book.loaded("lara");
        // Finished pages between crashes never add up.
        for _ in 0..5 {
            assert_eq!(book.crashed("lara"), Some(Crash::ReloadNow));
            book.loaded("lara");
        }
        assert_eq!(book.crashed("lara"), Some(Crash::ReloadNow));
        assert_eq!(book.crashed("lara"), Some(Crash::ReloadNow));
        assert_eq!(book.crashed("lara"), Some(Crash::GiveUp));
        // The person opens it again: it loads, with a fresh run of tries.
        book.leave();
        assert_eq!(book.open("lara"), (Show::Reload, None));
        assert_eq!(book.crashed("lara"), Some(Crash::ReloadNow));
    }

    #[test]
    fn a_page_that_crashed_while_hidden_loads_when_it_shows() {
        let mut book = ViewBook::default();
        book.open("lara");
        book.leave();
        assert_eq!(book.crashed("lara"), Some(Crash::ReloadLater));
        assert_eq!(book.open("lara"), (Show::Reload, None));
        assert_eq!(book.open("lara"), (Show::Keep, None));
    }

    #[test]
    fn a_removed_or_failed_view_is_forgotten() {
        let mut book = ViewBook::default();
        book.open("lara");
        assert!(book.remove("lara"));
        assert_eq!(book.shown(), None);
        assert!(!book.remove("lara"));
        assert_eq!(book.open("lara"), (Show::Make, None));
        book.not_made("lara");
        assert_eq!(book.shown(), None);
        assert_eq!(book.open("lara"), (Show::Make, None));
    }

    #[test]
    fn an_applet_beside_the_pages_keeps_a_bar_over_its_view() {
        let (bar, view) = rect(600.0, 8.0, 400.0, 700.0).under_bar().unwrap();
        assert_eq!(bar, rect(600.0, 8.0, 400.0, SIDE_BAR));
        assert_eq!(view, rect(600.0, 8.0 + SIDE_BAR, 400.0, 700.0 - SIDE_BAR));
        assert_eq!(
            rect(0.0, 0.0, 400.0, SIDE_BAR).under_bar(),
            None,
            "no room for the view"
        );
        assert_eq!(rect(0.0, 0.0, 0.5, 700.0).under_bar(), None);
        assert_eq!(rect(f64::NAN, 0.0, 400.0, 700.0).under_bar(), None);
    }

    #[test]
    fn a_daily_cap_is_a_whole_number_in_bounds_or_left_out() {
        assert_eq!(check_cap(None, 10), Ok(None));
        assert_eq!(check_cap(Some(0.0), 10), Ok(Some(0)));
        assert_eq!(check_cap(Some(10.0), 10), Ok(Some(10)));
        for bad in [-1.0, 1.5, 11.0, f64::NAN, f64::INFINITY] {
            assert!(check_cap(Some(bad), 10).is_err(), "{bad}");
        }
        let max = 1_000_000_000_000;
        assert_eq!(check_cap(Some(max as f64), max), Ok(Some(max)));
    }

    #[test]
    fn only_the_applets_own_page_may_open_a_file_picker() {
        assert!(picker_belongs("applet", "lara", "lara"));
        assert!(!picker_belongs("applet", "notes", "lara"), "another applet");
        assert!(!picker_belongs("https", "lara", "lara"), "a web page");
        assert!(
            !picker_belongs("applet", "Lara", "Lara"),
            "a name the rules refuse"
        );
        assert!(!picker_belongs("applet", "", ""));
    }

    #[test]
    fn a_pick_goes_back_only_when_it_fits_the_input() {
        assert!(pick_fits(1, false));
        assert!(pick_fits(3, true));
        assert!(!pick_fits(0, true), "nothing picked");
        assert!(!pick_fits(2, false), "one file input");
        assert!(!pick_fits(MAX_PICKED + 1, true));
    }

    #[test]
    fn work_the_command_gave_up_on_never_runs_late() {
        // In time: the work runs, and the command waits for its answer.
        let claim = Claim::default();
        assert!(claim.take());
        assert!(!claim.drop_unless_taken());
        // Late: the command gives up first; the work, when it comes, stops.
        let claim = Claim::default();
        assert!(claim.drop_unless_taken());
        assert!(!claim.take());
        assert!(claim.drop_unless_taken());
    }
}
