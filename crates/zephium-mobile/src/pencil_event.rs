//! Apple Pencil for web pages: the `applet-pencil` event contract every page
//! view receives and the `window.appletHost` object, built here so it is
//! tested on any host.
//!
//! The iOS side (`app/pencil.rs`, `app/pencil_page.rs`) reads UIKit's
//! values and hands them to these functions; the scripts it runs in a page
//! are only what [`script`] and [`support_script`] return.
//!
//! Coordinates: UIKit gives points in the page view's scroll view. Divided
//! by the zoom scale they are the page's document coordinates in CSS px
//! (`pageX`/`pageY`); [`script`] then subtracts the layout viewport's
//! origin in the page itself, so every `x`/`y` a page reads is what
//! `clientX`/`clientY` of a pointer event at that spot would be.
//!
//! Time: every `time` is Unix milliseconds of the event itself. UIKit
//! stamps events in seconds since boot ([`event_unix_ms`] turns that into
//! wall time), so `time` compares with `Date.now()` and with
//! `performance.timeOrigin + event.timeStamp` of a pointer event.

use std::collections::VecDeque;

use serde::Serialize;

/// The event a page listens for on `window`.
pub const EVENT_NAME: &str = "applet-pencil";

/// Version of the event detail and of `window.appletHost`. New optional
/// fields keep it at 1.
pub const CONTRACT_VERSION: u32 = 1;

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

/// Most samples one script carries; UIKit coalesces a few per frame.
pub const MAX_SAMPLES_PER_SCRIPT: usize = 64;

/// A hover change this much of a frame after the last one sent waits for
/// the next frame. Below 1 so that UIKit's per-frame delivery, which jitters,
/// is not halved.
const FRAME_SLACK: f64 = 0.9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Tap,
    Squeeze,
    /// The pencil hovering over the page, while the page asked for it.
    Hover,
    /// The pencil tip on the glass, while the page asked for it.
    Sample,
}

/// `UIPencilInteractionPhase`, also used for hover and for touch phases. A
/// tap is always `Ended`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Began,
    Changed,
    Ended,
    Cancelled,
}

impl Phase {
    /// From UIKit's raw `UIPencilInteractionPhase`; `None` for a value
    /// UIKit does not document.
    pub fn from_raw(raw: usize) -> Option<Self> {
        match raw {
            0 => Some(Self::Began),
            1 => Some(Self::Changed),
            2 => Some(Self::Ended),
            3 => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// From a `UIGestureRecognizerState`: began 1, changed 2, ended 3,
    /// cancelled 4. Possible (0) and failed (5) are no phase.
    pub fn from_recognizer_state(raw: isize) -> Option<Self> {
        match raw {
            1 => Some(Self::Began),
            2 => Some(Self::Changed),
            3 => Some(Self::Ended),
            4 => Some(Self::Cancelled),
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

/// A point in the page's document, CSS px, from a point in the page view's
/// scroll view (UIKit points, the scroll offset included) and the scroll
/// view's zoom scale. `None` when a value is not a finite number.
pub fn document_point(x: f64, y: f64, zoom: f64) -> Option<(f64, f64)> {
    let zoom = sane_zoom(zoom);
    let point = (x / zoom, y / zoom);
    (point.0.is_finite() && point.1.is_finite()).then_some(point)
}

/// The scroll-view point of a document point; the inverse of
/// [`document_point`].
pub fn scroll_point(x: f64, y: f64, zoom: f64) -> Option<(f64, f64)> {
    let zoom = sane_zoom(zoom);
    let point = (x * zoom, y * zoom);
    (point.0.is_finite() && point.1.is_finite()).then_some(point)
}

fn sane_zoom(zoom: f64) -> f64 {
    if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    }
}

/// Where the pencil hovered. `x`/`y` are document CSS px here and
/// viewport CSS px on the page (see [`script`]); angles in radians.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Hover {
    pub x: f64,
    pub y: f64,
    pub altitude: f64,
    pub azimuth: f64,
    /// Radians; 0 from a pencil without roll. Absent before iOS 17.5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roll: Option<f64>,
    /// 0 at the glass to 1 at the edge of hover range.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub z: Option<f64>,
}

impl Hover {
    /// `None` when the point or an angle is not a finite number; a roll or
    /// z that is not finite is left out.
    pub fn new(
        point: (f64, f64),
        altitude: f64,
        azimuth: f64,
        roll: Option<f64>,
        z: Option<f64>,
    ) -> Option<Self> {
        let hover = Self {
            x: point.0,
            y: point.1,
            altitude,
            azimuth,
            roll: roll.filter(|roll| roll.is_finite()),
            z: z.filter(|z| z.is_finite()).map(|z| z.clamp(0.0, 1.0)),
        };
        [hover.x, hover.y, hover.altitude, hover.azimuth]
            .iter()
            .all(|value| value.is_finite())
            .then_some(hover)
    }
}

/// Whether a hover pose comes from Apple Pencil. A mouse or trackpad
/// pointer hovers too; UIKit reports 0 altitude and 0 z for devices that
/// have neither, and a pencil in range always has some altitude.
pub fn is_pencil_pose(altitude: f64, z: f64) -> bool {
    (altitude.is_finite() && altitude > 0.0) || (z.is_finite() && z > 0.0)
}

/// The event's `detail`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Detail {
    pub v: u32,
    pub kind: Kind,
    pub phase: Phase,
    /// Taps and squeezes only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred: Option<PreferredAction>,
    /// Absent from the wire text when the pencil did not hover.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hover: Option<Hover>,
    /// Samples only: the tip, like `hover`'s `x`/`y`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    /// Samples only: radians; absent before iOS 17.5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roll: Option<f64>,
    /// Unix milliseconds of the event, comparable with `Date.now()`.
    pub time: f64,
}

/// Milliseconds to three decimals: samples come 4 ms apart.
fn round_time(time: f64) -> f64 {
    if time.is_finite() {
        (time * 1000.0).round() / 1000.0
    } else {
        0.0
    }
}

impl Detail {
    /// A tap or a squeeze.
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
            preferred: Some(preferred),
            hover,
            x: None,
            y: None,
            roll: None,
            time: round_time(time),
        }
    }

    /// The pencil hovering.
    pub fn hover(phase: Phase, hover: Hover, time: f64) -> Self {
        Self {
            v: CONTRACT_VERSION,
            kind: Kind::Hover,
            phase,
            preferred: None,
            hover: Some(hover),
            x: None,
            y: None,
            roll: None,
            time: round_time(time),
        }
    }

    /// One touch sample at a document point; `None` when the point is not
    /// finite. A roll that is not finite is left out.
    pub fn sample(phase: Phase, point: (f64, f64), roll: Option<f64>, time: f64) -> Option<Self> {
        (point.0.is_finite() && point.1.is_finite()).then(|| Self {
            v: CONTRACT_VERSION,
            kind: Kind::Sample,
            phase,
            preferred: None,
            hover: None,
            x: Some(point.0),
            y: Some(point.1),
            roll: roll.filter(|roll| roll.is_finite()),
            time: round_time(time),
        })
    }
}

/// Unix milliseconds of an event UIKit stamped `event_uptime` seconds after
/// boot, given the clock and the uptime now. An event is never in the future.
pub fn event_unix_ms(now_unix_ms: f64, uptime_now: f64, event_uptime: f64) -> f64 {
    let age = (uptime_now - event_uptime).max(0.0);
    now_unix_ms - age * 1000.0
}

/// The script that dispatches each of `details` on the page's `window`, in
/// order. Points go in as document CSS px; the script turns them into
/// viewport px against the layout viewport at the moment it runs, as
/// `clientX = pageX - layout viewport origin`. Every value in it is
/// serialized by serde_json; no page or person supplies text.
pub fn script(details: &[Detail]) -> String {
    let name = serde_json::to_string(EVENT_NAME).unwrap_or_default();
    let details = serde_json::to_string(details).unwrap_or_else(|_| "[]".into());
    format!(
        "(() => {{ const v = window.visualViewport; \
         const ox = v ? v.pageLeft - v.offsetLeft : window.scrollX; \
         const oy = v ? v.pageTop - v.offsetTop : window.scrollY; \
         const r = (n) => Math.round(n * 100) / 100; \
         for (const d of {details}) {{ const p = d.hover || d; \
         if (typeof p.x === 'number') {{ p.x = r(p.x - ox); p.y = r(p.y - oy); }} \
         window.dispatchEvent(new CustomEvent({name}, {{ detail: d }})); }} }})(); void 0;"
    )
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

/// Turns a hover recognizer's callbacks into the hover events a page gets:
/// Apple Pencil only, a `began` before any `changed`, an `ended` only
/// after a `began`, and at most one `changed` per display frame.
#[derive(Debug, Default)]
pub struct HoverGate {
    active: bool,
    last_sent: Option<f64>,
}

impl HoverGate {
    /// The phase to send for a callback of `phase` at `uptime` seconds, or
    /// `None` to send nothing. `pencil` is [`is_pencil_pose`] of the pose;
    /// `frame` is the display's seconds per frame.
    pub fn admit(&mut self, phase: Phase, pencil: bool, uptime: f64, frame: f64) -> Option<Phase> {
        match phase {
            Phase::Began | Phase::Changed => {
                if !pencil {
                    return None;
                }
                if !self.active {
                    self.active = true;
                    self.last_sent = Some(uptime);
                    return Some(Phase::Began);
                }
                if let Some(last) = self.last_sent {
                    if uptime >= last && uptime - last < frame * FRAME_SLACK {
                        return None;
                    }
                }
                self.last_sent = Some(uptime);
                Some(Phase::Changed)
            }
            Phase::Ended | Phase::Cancelled => {
                if !self.active {
                    return None;
                }
                self.reset();
                Some(phase)
            }
        }
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.last_sent = None;
    }
}

/// Which Apple Pencil is in use, as far as an app can tell. UIKit names no
/// model; only a Pencil Pro squeezes or rolls, so those make it `Pro`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum PencilModel {
    #[serde(rename = "pro")]
    Pro,
    #[serde(rename = "2")]
    Second,
    #[serde(rename = "usb-c")]
    UsbC,
    #[serde(rename = "1")]
    First,
    #[default]
    #[serde(rename = "unknown")]
    Unknown,
}

/// `appletHost.pencil`: what the app has seen the pencil do. Every flag
/// starts false and turns true when an event shows it; none turns back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Capabilities {
    pub model: PencilModel,
    pub hover: bool,
    pub squeeze: bool,
    pub roll: bool,
    pub haptics: bool,
}

impl Capabilities {
    /// Learns from one event sent to a page; true when anything changed.
    pub fn learn(&mut self, detail: &Detail) -> bool {
        let before = *self;
        let pro = |caps: &mut Self| {
            caps.model = PencilModel::Pro;
            caps.haptics = true;
        };
        if detail.kind == Kind::Squeeze {
            self.squeeze = true;
            pro(self);
        }
        let z = detail.hover.and_then(|hover| hover.z);
        if detail.kind == Kind::Hover || z.is_some_and(|z| z > 0.0) {
            self.hover = true;
        }
        let roll = detail.hover.and_then(|hover| hover.roll).or(detail.roll);
        if roll.is_some_and(|roll| roll != 0.0) {
            self.roll = true;
            pro(self);
        }
        *self != before
    }
}

/// Name of the page's script message handler; see `crate::pencil_host`.
pub const MESSAGE_HANDLER: &str = "zephiumApplet";

/// Runs at document start in the main frame of every page view: a page can
/// test `window.appletHost` before the first event. `seed` is what the app
/// has learned of the pencil so far; the page's copy also learns from each
/// event it gets. The three functions only post a small JSON message to
/// [`MESSAGE_HANDLER`], which accepts nothing else.
pub fn support_script(seed: Capabilities) -> String {
    let seed = serde_json::to_string(&seed).unwrap_or_else(|_| "{}".into());
    let name = serde_json::to_string(EVENT_NAME).unwrap_or_default();
    let handler = serde_json::to_string(MESSAGE_HANDLER).unwrap_or_default();
    format!(
        "(() => {{ try {{ \
const caps = Object.assign({{ model: 'unknown', hover: false, squeeze: false, roll: false, haptics: false }}, {seed}); \
const pro = () => {{ caps.model = 'pro'; caps.haptics = true; }}; \
window.addEventListener({name}, (e) => {{ const d = e.detail; if (!d || typeof d !== 'object') return; \
const h = d.hover && typeof d.hover === 'object' ? d.hover : null; \
if (d.kind === 'squeeze') {{ caps.squeeze = true; pro(); }} \
if (d.kind === 'hover' || (h && typeof h.z === 'number' && h.z > 0)) caps.hover = true; \
const roll = h ? h.roll : d.roll; if (typeof roll === 'number' && roll !== 0) {{ caps.roll = true; pro(); }} }}, true); \
const pencil = Object.freeze({{ get model() {{ return caps.model; }}, get hover() {{ return caps.hover; }}, \
get squeeze() {{ return caps.squeeze; }}, get roll() {{ return caps.roll; }}, get haptics() {{ return caps.haptics; }} }}); \
let port = null; try {{ port = window.webkit.messageHandlers[{handler}] || null; }} catch (_) {{}} \
const post = (m) => {{ if (port) {{ try {{ port.postMessage(JSON.stringify(m)); }} catch (_) {{}} }} }}; \
const finite = (n) => typeof n === 'number' && Number.isFinite(n); \
const pencilStream = Object.freeze((o) => {{ const s = o && typeof o === 'object' ? o : {{}}; post({{ op: 'stream', hover: !!s.hover, samples: !!s.samples }}); }}); \
const pencilFeedback = Object.freeze((kind, at) => {{ if (kind !== 'snap' || !at || !finite(at.x) || !finite(at.y)) return; \
const v = window.visualViewport; const ox = v ? v.pageLeft - v.offsetLeft : window.scrollX; const oy = v ? v.pageTop - v.offsetTop : window.scrollY; \
post({{ op: 'feedback', kind: 'snap', x: at.x + ox, y: at.y + oy }}); }}); \
const inkSurface = Object.freeze((on) => {{ post({{ op: 'ink', on: !!on }}); }}); \
const door = (() => {{ try {{ const d = window.__zephiumAppletDoor; delete window.__zephiumAppletDoor; return d && typeof d === 'object' ? d : {{}}; }} catch (_) {{ return {{}}; }} }})(); \
Object.defineProperty(window, 'appletHost', {{ value: Object.freeze(Object.assign({{}}, door, {{ name: 'zephium', version: 1, pencil, pencilStream, pencilFeedback, inkSurface }})), \
writable: false, enumerable: false, configurable: false }}); \
}} catch (_) {{}} }})();"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hover(x: f64, y: f64) -> Hover {
        Hover::new((x, y), 0.5, 1.25, Some(0.75), Some(0.4)).unwrap()
    }

    #[test]
    fn detail_uses_the_contract_names() {
        let detail = Detail::new(
            Kind::Squeeze,
            Phase::Began,
            PreferredAction::ShowContextualPalette,
            Some(hover(20.0, 30.0)),
            1_700_000_000_123.456_7,
        );
        let value = serde_json::to_value(detail).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "v": 1,
                "kind": "squeeze",
                "phase": "began",
                "preferred": "show-contextual-palette",
                "hover": {"x": 20.0, "y": 30.0, "altitude": 0.5, "azimuth": 1.25, "roll": 0.75, "z": 0.4},
                "time": 1_700_000_000_123.457,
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
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["kind", "phase", "preferred", "time", "v"]);
    }

    #[test]
    fn a_hover_event_has_no_preferred_action() {
        let detail = Detail::hover(Phase::Changed, hover(1.0, 2.0), 9.0);
        let value = serde_json::to_value(detail).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "v": 1, "kind": "hover", "phase": "changed",
                "hover": {"x": 1.0, "y": 2.0, "altitude": 0.5, "azimuth": 1.25, "roll": 0.75, "z": 0.4},
                "time": 9.0,
            })
        );
    }

    #[test]
    fn a_sample_carries_its_point_roll_and_time() {
        let detail = Detail::sample(Phase::Changed, (3.5, 4.25), Some(-0.5), 12.000_4).unwrap();
        assert_eq!(
            serde_json::to_value(detail).unwrap(),
            serde_json::json!({
                "v": 1, "kind": "sample", "phase": "changed",
                "x": 3.5, "y": 4.25, "roll": -0.5, "time": 12.0,
            })
        );
        // Before iOS 17.5 there is no roll to send.
        let old = Detail::sample(Phase::Began, (1.0, 1.0), None, 1.0).unwrap();
        assert!(serde_json::to_value(old).unwrap().get("roll").is_none());
        let bad_roll = Detail::sample(Phase::Began, (1.0, 1.0), Some(f64::NAN), 1.0).unwrap();
        assert_eq!(bad_roll.roll, None);
        assert!(Detail::sample(Phase::Began, (f64::NAN, 1.0), None, 1.0).is_none());
        assert!(Detail::sample(Phase::Began, (1.0, f64::INFINITY), None, 1.0).is_none());
    }

    #[test]
    fn script_dispatches_each_detail_in_order_in_viewport_px() {
        let tap = Detail::new(
            Kind::Tap,
            Phase::Ended,
            PreferredAction::SwitchEraser,
            None,
            42.0,
        );
        let sample = Detail::sample(Phase::Began, (10.0, 20.0), Some(0.0), 43.0).unwrap();
        let script = script(&[tap, sample]);
        assert_eq!(
            script,
            "(() => { const v = window.visualViewport; \
             const ox = v ? v.pageLeft - v.offsetLeft : window.scrollX; \
             const oy = v ? v.pageTop - v.offsetTop : window.scrollY; \
             const r = (n) => Math.round(n * 100) / 100; \
             for (const d of [{\"v\":1,\"kind\":\"tap\",\"phase\":\"ended\",\"preferred\":\"switch-eraser\",\"time\":42.0},\
             {\"v\":1,\"kind\":\"sample\",\"phase\":\"began\",\"x\":10.0,\"y\":20.0,\"roll\":0.0,\"time\":43.0}]) \
             { const p = d.hover || d; \
             if (typeof p.x === 'number') { p.x = r(p.x - ox); p.y = r(p.y - oy); } \
             window.dispatchEvent(new CustomEvent(\"applet-pencil\", { detail: d })); } })(); void 0;"
        );
        assert_eq!(super::script(&[]).matches("for (const d of []").count(), 1);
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
        let states = [
            (0, None),
            (1, Some(Phase::Began)),
            (2, Some(Phase::Changed)),
            (3, Some(Phase::Ended)),
            (4, Some(Phase::Cancelled)),
            (5, None),
            (-1, None),
        ];
        for (raw, phase) in states {
            assert_eq!(Phase::from_recognizer_state(raw), phase, "state {raw}");
        }
    }

    #[test]
    fn document_points_undo_the_zoom() {
        // (name, x, y, zoom, expected)
        let cases = [
            ("unzoomed", 10.0, 20.0, 1.0, Some((10.0, 20.0))),
            ("zoomed in", 10.0, 20.0, 2.0, Some((5.0, 10.0))),
            (
                "zero zoom reads as one",
                10.0,
                20.0,
                0.0,
                Some((10.0, 20.0)),
            ),
            (
                "bad zoom reads as one",
                10.0,
                20.0,
                f64::NAN,
                Some((10.0, 20.0)),
            ),
            (
                "negative zoom reads as one",
                10.0,
                20.0,
                -2.0,
                Some((10.0, 20.0)),
            ),
            (
                "scrolled above the content",
                10.0,
                -64.0,
                1.0,
                Some((10.0, -64.0)),
            ),
            ("bad point", f64::INFINITY, 20.0, 1.0, None),
        ];
        for (name, x, y, zoom, expected) in cases {
            assert_eq!(document_point(x, y, zoom), expected, "{name}");
            if let Some((dx, dy)) = expected {
                let back = scroll_point(dx, dy, zoom).unwrap();
                let zoom = sane_zoom(zoom);
                assert!(
                    (back.0 - x).abs() < 1e-9 && (back.1 - y).abs() < 1e-9,
                    "{name} {zoom}"
                );
            }
        }
        assert_eq!(scroll_point(f64::NAN, 1.0, 1.0), None);
    }

    #[test]
    fn hover_cases() {
        let ok = Hover::new((1.0, 2.0), 0.3, 0.4, Some(0.1), Some(0.5)).unwrap();
        assert_eq!((ok.roll, ok.z), (Some(0.1), Some(0.5)));
        assert!(Hover::new((f64::NAN, 2.0), 0.3, 0.4, None, None).is_none());
        assert!(Hover::new((1.0, 2.0), f64::NAN, 0.4, None, None).is_none());
        assert!(Hover::new((1.0, 2.0), 0.3, f64::INFINITY, None, None).is_none());
        let odd = Hover::new((1.0, 2.0), 0.3, 0.4, Some(f64::NAN), Some(f64::NAN)).unwrap();
        assert_eq!((odd.roll, odd.z), (None, None));
        let far = Hover::new((1.0, 2.0), 0.3, 0.4, None, Some(1.5)).unwrap();
        assert_eq!(far.z, Some(1.0));
        let low = Hover::new((1.0, 2.0), 0.3, 0.4, None, Some(-0.1)).unwrap();
        assert_eq!(low.z, Some(0.0));
    }

    #[test]
    fn pencil_poses_are_told_from_a_pointer() {
        assert!(is_pencil_pose(0.8, 0.3));
        assert!(is_pencil_pose(0.8, 0.0));
        assert!(is_pencil_pose(0.0, 0.2));
        assert!(!is_pencil_pose(0.0, 0.0), "a trackpad or mouse");
        assert!(!is_pencil_pose(f64::NAN, f64::NAN));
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
        // A 240 Hz sample keeps its sub-millisecond place.
        let at = event_unix_ms(1_700_000_000_000.0, 500.0, 499.995_833);
        let detail = Detail::sample(Phase::Changed, (0.0, 0.0), None, at).unwrap();
        assert!(
            (detail.time - 1_699_999_999_995.833).abs() < 0.001,
            "{}",
            detail.time
        );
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
    fn hover_gate_sends_one_change_per_frame() {
        let frame = 1.0 / 120.0;
        let mut gate = HoverGate::default();
        // A change before any began opens the hover.
        assert_eq!(
            gate.admit(Phase::Changed, true, 1.0, frame),
            Some(Phase::Began)
        );
        // Two callbacks in one frame: the second waits.
        assert_eq!(gate.admit(Phase::Changed, true, 1.002, frame), None);
        assert_eq!(
            gate.admit(Phase::Changed, true, 1.0 + frame, frame),
            Some(Phase::Changed)
        );
        // Slightly early by jitter still goes.
        let next = 1.0 + frame + frame * 0.95;
        assert_eq!(
            gate.admit(Phase::Changed, true, next, frame),
            Some(Phase::Changed)
        );
        // A clock that went back does not stall the stream.
        assert_eq!(
            gate.admit(Phase::Changed, true, 0.5, frame),
            Some(Phase::Changed)
        );
        assert_eq!(
            gate.admit(Phase::Ended, false, 2.0, frame),
            Some(Phase::Ended)
        );
        // Nothing to end twice.
        assert_eq!(gate.admit(Phase::Ended, true, 2.1, frame), None);
        assert_eq!(gate.admit(Phase::Cancelled, true, 2.1, frame), None);
    }

    #[test]
    fn hover_gate_ignores_a_pointer() {
        let frame = 1.0 / 60.0;
        let mut gate = HoverGate::default();
        assert_eq!(gate.admit(Phase::Began, false, 1.0, frame), None);
        assert_eq!(gate.admit(Phase::Changed, false, 1.1, frame), None);
        assert_eq!(gate.admit(Phase::Ended, false, 1.2, frame), None);
        assert_eq!(
            gate.admit(Phase::Began, true, 2.0, frame),
            Some(Phase::Began)
        );
        assert_eq!(
            gate.admit(Phase::Cancelled, true, 2.5, frame),
            Some(Phase::Cancelled)
        );
        gate.admit(Phase::Began, true, 3.0, frame);
        gate.reset();
        assert_eq!(gate.admit(Phase::Ended, true, 3.1, frame), None);
    }

    #[test]
    fn capabilities_learn_only_what_events_show() {
        let mut caps = Capabilities::default();
        assert_eq!(
            serde_json::to_value(caps).unwrap(),
            serde_json::json!({"model": "unknown", "hover": false, "squeeze": false, "roll": false, "haptics": false})
        );
        let tap = Detail::new(Kind::Tap, Phase::Ended, PreferredAction::Ignore, None, 1.0);
        assert!(!caps.learn(&tap), "a tap comes from a Pencil 2 or a Pro");
        let no_roll = Detail::sample(Phase::Changed, (1.0, 1.0), Some(0.0), 1.0).unwrap();
        assert!(!caps.learn(&no_roll), "roll 0 is any pencil");
        let low = Hover::new((0.0, 0.0), 0.5, 0.5, Some(0.0), Some(0.2)).unwrap();
        let tap_in_range = Detail::new(
            Kind::Tap,
            Phase::Ended,
            PreferredAction::Ignore,
            Some(low),
            1.0,
        );
        assert!(caps.learn(&tap_in_range));
        assert!(caps.hover && caps.model == PencilModel::Unknown);
        let rolled = Detail::sample(Phase::Changed, (1.0, 1.0), Some(0.3), 1.0).unwrap();
        assert!(caps.learn(&rolled));
        assert_eq!(
            (caps.roll, caps.haptics, caps.model),
            (true, true, PencilModel::Pro)
        );
        let mut squeezed = Capabilities::default();
        let squeeze = Detail::new(
            Kind::Squeeze,
            Phase::Began,
            PreferredAction::Ignore,
            None,
            1.0,
        );
        assert!(squeezed.learn(&squeeze));
        assert_eq!(
            serde_json::to_value(squeezed).unwrap(),
            serde_json::json!({"model": "pro", "hover": false, "squeeze": true, "roll": false, "haptics": true})
        );
        assert!(!squeezed.learn(&squeeze));
    }

    #[test]
    fn models_use_the_contract_names() {
        let cases = [
            (PencilModel::Pro, "pro"),
            (PencilModel::Second, "2"),
            (PencilModel::UsbC, "usb-c"),
            (PencilModel::First, "1"),
            (PencilModel::Unknown, "unknown"),
        ];
        for (model, wire) in cases {
            assert_eq!(serde_json::to_value(model).unwrap(), wire);
        }
    }

    #[test]
    fn support_script_defines_a_frozen_host_and_reaches_only_its_handler() {
        let script = support_script(Capabilities::default());
        assert!(script.contains("'appletHost'"));
        assert!(script.contains(
            "name: 'zephium', version: 1, pencil, pencilStream, pencilFeedback, inkSurface"
        ));
        assert!(script.contains("writable: false"));
        assert!(script.contains("configurable: false"));
        assert!(script.contains("Object.freeze({ get model()"));
        assert!(script.contains("window.webkit.messageHandlers[\"zephiumApplet\"]"));
        assert_eq!(script.matches("postMessage").count(), 1);
        assert!(!script.contains("__TAURI"));
        assert!(!script.contains("ipc"));
        // The seed goes in as JSON.
        let seeded = support_script(Capabilities {
            model: PencilModel::Pro,
            squeeze: true,
            haptics: true,
            ..Capabilities::default()
        });
        assert!(seeded.contains(
            "{\"model\":\"pro\",\"hover\":false,\"squeeze\":true,\"roll\":false,\"haptics\":true}"
        ));
    }

    #[test]
    fn test_page_is_self_contained() {
        assert!(PENCIL_TEST_URL.starts_with("https://") && PENCIL_TEST_URL.contains(".invalid/"));
        let html = PENCIL_TEST_HTML.to_ascii_lowercase();
        assert!(html.contains(EVENT_NAME));
        assert!(html.contains("applethost"));
        assert!(html.contains("touch-action: none"));
        for call in ["pencilstream", "pencilfeedback", "inksurface"] {
            assert!(html.contains(call), "the test page never calls {call}");
        }
        for external in ["src=\"http", "href=\"http", "url(http", "@import", "<link"] {
            assert!(!html.contains(external), "the test page loads {external}");
        }
    }
}
