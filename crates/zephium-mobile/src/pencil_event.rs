//! Apple Pencil double-tap and squeeze as a page event: the `applet-pencil`
//! contract every page view receives, built here so it is tested on any host.
//!
//! The iOS side (`app/pencil.rs`) reads UIKit's values and hands them to
//! these functions; the script it runs in the active page is only what
//! [`script`] returns.

use std::collections::VecDeque;

use serde::Serialize;

/// The event a page listens for on `window`.
pub const EVENT_NAME: &str = "applet-pencil";

/// Version of the event detail and of `window.appletHost`.
pub const CONTRACT_VERSION: u32 = 1;

/// Runs at document start in the main frame of every page view: a page can
/// test `window.appletHost` before the first event. It carries no
/// function and reaches no native code.
pub const SUPPORT_SCRIPT: &str = "(() => { try { Object.defineProperty(window, 'appletHost', { value: Object.freeze({ name: 'zephium', version: 1, pencil: true }), writable: false, enumerable: false, configurable: false }); } catch (_) {} })();";

/// The address of the built-in Pencil test page. `.invalid` never resolves,
/// so only the app's own loader shows a page there.
pub const PENCIL_TEST_URL: &str = "https://pencil-test.zephium.invalid/";

/// The test page, loaded from the app itself.
pub const PENCIL_TEST_HTML: &str = include_str!("../test-pages/pencil.html");

/// Two deliveries of one 17.5 event carry the same timestamp; allow for
/// float noise only.
pub const SAME_EVENT_SECONDS: f64 = 0.001;

/// The pre-17.5 tap has no timestamp, so the delivery time stands in. Two
/// interactions get it within one run-loop turn; a person cannot tap twice
/// this fast.
pub const SAME_TAP_SECONDS: f64 = 0.05;

/// How many recent deliveries [`Dedup`] remembers.
const DEDUP_MEMORY: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Tap,
    Squeeze,
}

/// `UIPencilInteractionPhase`. A tap is always `Ended`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Began,
    Changed,
    Ended,
    Cancelled,
}

impl Phase {
    /// From UIKit's raw value; `None` for a value UIKit does not document.
    pub fn from_raw(raw: usize) -> Option<Self> {
        match raw {
            0 => Some(Self::Began),
            1 => Some(Self::Changed),
            2 => Some(Self::Ended),
            3 => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// `UIPencilPreferredAction`: what the person chose in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreferredAction {
    Ignore,
    SwitchEraser,
    SwitchPrevious,
    ShowColorPalette,
    ShowInkAttributes,
    ShowContextualPalette,
    RunShortcut,
    Unknown,
}

impl PreferredAction {
    pub fn from_raw(raw: isize) -> Self {
        match raw {
            0 => Self::Ignore,
            1 => Self::SwitchEraser,
            2 => Self::SwitchPrevious,
            3 => Self::ShowColorPalette,
            4 => Self::ShowInkAttributes,
            5 => Self::ShowContextualPalette,
            6 => Self::RunShortcut,
            _ => Self::Unknown,
        }
    }
}

/// Where the pencil hovered: viewport CSS px, angles in radians.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Hover {
    pub x: f64,
    pub y: f64,
    pub altitude: f64,
    pub azimuth: f64,
}

impl Hover {
    /// From a point in the page view's own coordinates (UIKit points). With
    /// no pinch zoom one point is one CSS px times the page's zoom scale, so
    /// this is the `clientX`/`clientY` a pointer event there would carry.
    /// `None` when any value is not a finite number.
    pub fn from_view(x: f64, y: f64, zoom: f64, altitude: f64, azimuth: f64) -> Option<Self> {
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        };
        let hover = Self {
            x: round2(x / zoom),
            y: round2(y / zoom),
            altitude,
            azimuth,
        };
        [hover.x, hover.y, hover.altitude, hover.azimuth]
            .iter()
            .all(|value| value.is_finite())
            .then_some(hover)
    }
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// The event's `detail`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Detail {
    pub v: u32,
    pub kind: Kind,
    pub phase: Phase,
    pub preferred: PreferredAction,
    /// Absent from the wire text when the pencil did not hover.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hover: Option<Hover>,
    /// Unix milliseconds of the event, comparable with `Date.now()`.
    pub time: f64,
}

impl Detail {
    pub fn new(
        kind: Kind,
        phase: Phase,
        preferred: PreferredAction,
        hover: Option<Hover>,
        time: f64,
    ) -> Self {
        Self {
            v: CONTRACT_VERSION,
            kind,
            phase,
            preferred,
            hover,
            time: if time.is_finite() { time.round() } else { 0.0 },
        }
    }
}

/// Unix milliseconds of an event UIKit stamped `event_uptime` seconds after
/// boot, given the clock and the uptime now. An event is never in the future.
pub fn event_unix_ms(now_unix_ms: f64, uptime_now: f64, event_uptime: f64) -> f64 {
    let age = (uptime_now - event_uptime).max(0.0);
    now_unix_ms - age * 1000.0
}

/// The script that dispatches `detail` on the page's `window`. Every value
/// in it is serialized by serde_json; no page or person supplies text.
pub fn script(detail: &Detail) -> String {
    let name = serde_json::to_string(EVENT_NAME).unwrap_or_default();
    let detail = serde_json::to_string(detail).unwrap_or_else(|_| "null".into());
    format!("window.dispatchEvent(new CustomEvent({name}, {{ detail: {detail} }})); void 0;")
}

/// Drops the second delivery of one pencil event, which happens when more
/// than one interaction in the window sees it.
#[derive(Debug, Default)]
pub struct Dedup {
    recent: VecDeque<(Kind, Phase, f64)>,
}

impl Dedup {
    /// Whether this is the first delivery of the event of `kind` and
    /// `phase` at `uptime` seconds; deliveries within `window` seconds of
    /// a remembered one are the same event.
    pub fn first(&mut self, kind: Kind, phase: Phase, uptime: f64, window: f64) -> bool {
        let seen = self
            .recent
            .iter()
            .any(|&(k, p, at)| k == kind && p == phase && (at - uptime).abs() <= window);
        if seen {
            return false;
        }
        if self.recent.len() == DEDUP_MEMORY {
            self.recent.pop_front();
        }
        self.recent.push_back((kind, phase, uptime));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_uses_the_contract_names() {
        let hover = Hover::from_view(30.0, 45.0, 1.5, 0.5, 1.25);
        let detail = Detail::new(
            Kind::Squeeze,
            Phase::Began,
            PreferredAction::ShowContextualPalette,
            hover,
            1_700_000_000_123.4,
        );
        let value = serde_json::to_value(detail).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "v": 1,
                "kind": "squeeze",
                "phase": "began",
                "preferred": "show-contextual-palette",
                "hover": {"x": 20.0, "y": 30.0, "altitude": 0.5, "azimuth": 1.25},
                "time": 1_700_000_000_123.0,
            })
        );
    }

    #[test]
    fn a_tap_with_no_hover_omits_the_key() {
        let detail = Detail::new(Kind::Tap, Phase::Ended, PreferredAction::Ignore, None, 5.0);
        let value = serde_json::to_value(detail).unwrap();
        assert_eq!(value["kind"], "tap");
        assert_eq!(value["phase"], "ended");
        assert_eq!(value["preferred"], "ignore");
        assert!(value.as_object().unwrap().get("hover").is_none());
    }

    #[test]
    fn script_dispatches_one_custom_event_with_the_json_detail() {
        let detail = Detail::new(
            Kind::Tap,
            Phase::Ended,
            PreferredAction::SwitchEraser,
            None,
            42.0,
        );
        let script = script(&detail);
        assert_eq!(
            script,
            "window.dispatchEvent(new CustomEvent(\"applet-pencil\", { detail: \
             {\"v\":1,\"kind\":\"tap\",\"phase\":\"ended\",\"preferred\":\"switch-eraser\",\"time\":42.0} })); void 0;"
        );
    }

    #[test]
    fn preferred_actions_from_raw_values() {
        let cases = [
            (0, PreferredAction::Ignore, "ignore"),
            (1, PreferredAction::SwitchEraser, "switch-eraser"),
            (2, PreferredAction::SwitchPrevious, "switch-previous"),
            (3, PreferredAction::ShowColorPalette, "show-color-palette"),
            (4, PreferredAction::ShowInkAttributes, "show-ink-attributes"),
            (
                5,
                PreferredAction::ShowContextualPalette,
                "show-contextual-palette",
            ),
            (6, PreferredAction::RunShortcut, "run-shortcut"),
            (7, PreferredAction::Unknown, "unknown"),
            (-1, PreferredAction::Unknown, "unknown"),
        ];
        for (raw, action, wire) in cases {
            assert_eq!(PreferredAction::from_raw(raw), action, "raw {raw}");
            assert_eq!(serde_json::to_value(action).unwrap(), wire, "raw {raw}");
        }
    }

    #[test]
    fn phases_from_raw_values() {
        let cases = [
            (0, Some(Phase::Began)),
            (1, Some(Phase::Changed)),
            (2, Some(Phase::Ended)),
            (3, Some(Phase::Cancelled)),
            (4, None),
        ];
        for (raw, phase) in cases {
            assert_eq!(Phase::from_raw(raw), phase, "raw {raw}");
        }
    }

    #[test]
    fn hover_cases() {
        // (name, x, y, zoom, altitude, azimuth, expected)
        let cases = [
            ("unzoomed", 10.0, 20.0, 1.0, 0.3, 0.4, Some((10.0, 20.0))),
            ("zoomed in", 10.0, 20.0, 2.0, 0.3, 0.4, Some((5.0, 10.0))),
            ("rounded", 1.0, 2.0, 3.0, 0.3, 0.4, Some((0.33, 0.67))),
            (
                "zero zoom reads as one",
                10.0,
                20.0,
                0.0,
                0.3,
                0.4,
                Some((10.0, 20.0)),
            ),
            (
                "bad zoom reads as one",
                10.0,
                20.0,
                f64::NAN,
                0.3,
                0.4,
                Some((10.0, 20.0)),
            ),
            ("bad point", f64::INFINITY, 20.0, 1.0, 0.3, 0.4, None),
            ("bad angle", 10.0, 20.0, 1.0, f64::NAN, 0.4, None),
        ];
        for (name, x, y, zoom, altitude, azimuth, expected) in cases {
            let hover = Hover::from_view(x, y, zoom, altitude, azimuth);
            assert_eq!(hover.map(|h| (h.x, h.y)), expected, "{name}");
        }
    }

    #[test]
    fn a_non_finite_time_is_sent_as_zero() {
        let detail = Detail::new(
            Kind::Tap,
            Phase::Ended,
            PreferredAction::Ignore,
            None,
            f64::NAN,
        );
        assert_eq!(serde_json::to_value(detail).unwrap()["time"], 0.0);
    }

    #[test]
    fn event_time_counts_back_from_now() {
        assert!((event_unix_ms(10_000.0, 100.0, 99.5) - 9_500.0).abs() < 1e-9);
        // A timestamp after "now" (clock read before the event) is now.
        assert!((event_unix_ms(10_000.0, 100.0, 100.2) - 10_000.0).abs() < 1e-9);
    }

    #[test]
    fn dedup_drops_the_second_delivery_only() {
        let mut dedup = Dedup::default();
        assert!(dedup.first(Kind::Tap, Phase::Ended, 10.0, SAME_EVENT_SECONDS));
        assert!(!dedup.first(Kind::Tap, Phase::Ended, 10.0, SAME_EVENT_SECONDS));
        // A squeeze at the same time is another event.
        assert!(dedup.first(Kind::Squeeze, Phase::Ended, 10.0, SAME_EVENT_SECONDS));
        // So is the next phase of the same squeeze, and the next change.
        assert!(dedup.first(Kind::Squeeze, Phase::Changed, 10.008, SAME_EVENT_SECONDS));
        assert!(dedup.first(Kind::Squeeze, Phase::Changed, 10.016, SAME_EVENT_SECONDS));
        // A pre-17.5 tap delivered twice in one run-loop turn.
        assert!(dedup.first(Kind::Tap, Phase::Ended, 20.0, SAME_TAP_SECONDS));
        assert!(!dedup.first(Kind::Tap, Phase::Ended, 20.0004, SAME_TAP_SECONDS));
        assert!(dedup.first(Kind::Tap, Phase::Ended, 20.4, SAME_TAP_SECONDS));
    }

    #[test]
    fn dedup_remembers_a_bounded_number_of_events() {
        let mut dedup = Dedup::default();
        for at in 0..(DEDUP_MEMORY * 4) {
            assert!(dedup.first(Kind::Squeeze, Phase::Changed, at as f64, SAME_EVENT_SECONDS));
        }
        assert_eq!(dedup.recent.len(), DEDUP_MEMORY);
    }

    #[test]
    fn support_script_defines_a_frozen_flag_and_nothing_callable() {
        assert!(SUPPORT_SCRIPT.contains("'appletHost'"));
        assert!(
            SUPPORT_SCRIPT.contains("Object.freeze({ name: 'zephium', version: 1, pencil: true })")
        );
        assert!(SUPPORT_SCRIPT.contains("writable: false"));
        assert!(SUPPORT_SCRIPT.contains("configurable: false"));
        assert!(!SUPPORT_SCRIPT.contains("webkit"));
        assert!(!SUPPORT_SCRIPT.contains("__TAURI"));
        assert!(!SUPPORT_SCRIPT.contains("ipc"));
    }

    #[test]
    fn test_page_is_self_contained() {
        assert!(PENCIL_TEST_URL.starts_with("https://") && PENCIL_TEST_URL.contains(".invalid/"));
        let html = PENCIL_TEST_HTML.to_ascii_lowercase();
        assert!(html.contains(EVENT_NAME));
        assert!(html.contains("applethost"));
        assert!(html.contains("touch-action: none"));
        for external in ["src=\"http", "href=\"http", "url(http", "@import", "<link"] {
            assert!(!html.contains(external), "the test page loads {external}");
        }
    }
}
