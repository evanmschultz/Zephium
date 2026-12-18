//! What a page may ask of the app about Apple Pencil, through
//! `window.appletHost` (see `crate::pencil_event::support_script`): turn
//! its own hover and sample streams on or off, play a Pencil Pro haptic,
//! and make its page view an ink surface. Built here so the checks are
//! tested on any host; `app/pencil_page.rs` applies them.
//!
//! Every page can post to the handler, so a message is untrusted text: it
//! must be short, parse as exactly one of these three calls with no other
//! field, and come within the rate limit. Nothing here reaches any other
//! app function.

use serde::Deserialize;

/// Longest message accepted, in bytes; the longest valid one is ~80.
pub const MAX_MESSAGE_BYTES: usize = 256;

/// Largest coordinate accepted, CSS px; no page is larger.
pub const MAX_COORDINATE: f64 = 1.0e7;

/// Messages a page view may send at once, and per second after that.
pub const BURST: f64 = 20.0;
pub const PER_SECOND: f64 = 60.0;

/// One call a page made.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum HostCall {
    /// `appletHost.pencilStream({hover, samples})`.
    Stream { hover: bool, samples: bool },
    /// `appletHost.pencilFeedback("snap", {x, y})`, at a document point.
    Feedback { kind: Feedback, x: f64, y: f64 },
    /// `appletHost.inkSurface(on)`.
    Ink { on: bool },
}

/// The haptics a page may ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Feedback {
    /// `UICanvasFeedbackGenerator` `alignmentOccurredAtLocation:`.
    Snap,
}

/// Why a message was dropped. The page is not told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not a string, or longer than [`MAX_MESSAGE_BYTES`].
    Shape,
    /// Not one of the calls, or a field of the wrong type.
    Unknown,
    /// A coordinate out of range.
    Range,
    /// From a frame other than the main frame.
    Frame,
    /// Over the rate limit.
    Rate,
}

impl HostCall {
    pub fn parse(text: &str) -> Result<Self, Refusal> {
        if text.len() > MAX_MESSAGE_BYTES {
            return Err(Refusal::Shape);
        }
        let call: Self = serde_json::from_str(text).map_err(|_| Refusal::Unknown)?;
        if let Self::Feedback { x, y, .. } = call {
            let fits = |n: f64| n.is_finite() && n.abs() <= MAX_COORDINATE;
            if !fits(x) || !fits(y) {
                return Err(Refusal::Range);
            }
        }
        Ok(call)
    }
}

/// A token bucket per page view: [`BURST`] at once, [`PER_SECOND`] after.
#[derive(Debug, Clone)]
pub struct RateLimit {
    tokens: f64,
    last: Option<f64>,
}

impl Default for RateLimit {
    fn default() -> Self {
        Self {
            tokens: BURST,
            last: None,
        }
    }
}

impl RateLimit {
    /// Whether a message at `now` seconds (any steady clock) may pass.
    pub fn allow(&mut self, now: f64) -> bool {
        if let Some(last) = self.last {
            // A clock that went back refills nothing.
            let elapsed = (now - last).max(0.0);
            self.tokens = (self.tokens + elapsed * PER_SECOND).min(BURST);
        }
        self.last = Some(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// What [`ink_script`] adds while an ink surface is on: no long-press
/// callout, no text selection outside text fields, no element drag.
const INK_CSS: &str = "*, *::before, *::after { -webkit-touch-callout: none !important; \
-webkit-user-select: none !important; user-select: none !important; -webkit-user-drag: none !important; } \
input, textarea, [contenteditable]:not([contenteditable=\"false\"]), [contenteditable]:not([contenteditable=\"false\"]) * \
{ -webkit-user-select: text !important; user-select: text !important; }";

/// Id of the style element [`ink_script`] adds.
pub const INK_STYLE_ID: &str = "zephium-ink-surface";

/// The script that adds (`on`) or removes the ink style sheet. It runs in
/// the app's own content world: the page's CSP does not block it and the
/// page's scripts cannot see its variables. Removing restores the page's
/// own rules exactly.
pub fn ink_script(on: bool) -> String {
    let id = serde_json::to_string(INK_STYLE_ID).unwrap_or_default();
    let css = serde_json::to_string(INK_CSS).unwrap_or_default();
    format!(
        "(() => {{ const old = document.getElementById({id}); if (old) old.remove(); \
         if ({on}) {{ const s = document.createElement('style'); s.id = {id}; s.textContent = {css}; \
         (document.head || document.documentElement).appendChild(s); }} }})(); void 0;"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_calls_parse() {
        let cases = [
            (
                r#"{"op":"stream","hover":true,"samples":false}"#,
                HostCall::Stream {
                    hover: true,
                    samples: false,
                },
            ),
            (
                r#"{"op":"feedback","kind":"snap","x":10.5,"y":-3}"#,
                HostCall::Feedback {
                    kind: Feedback::Snap,
                    x: 10.5,
                    y: -3.0,
                },
            ),
            (r#"{"op":"ink","on":true}"#, HostCall::Ink { on: true }),
            (r#"{"on":false,"op":"ink"}"#, HostCall::Ink { on: false }),
        ];
        for (text, call) in cases {
            assert_eq!(HostCall::parse(text), Ok(call), "{text}");
        }
    }

    #[test]
    fn anything_else_is_refused() {
        let long = format!(r#"{{"op":"ink","on":true,"pad":"{}"}}"#, "x".repeat(300));
        let cases = [
            ("", Refusal::Unknown),
            ("null", Refusal::Unknown),
            ("[]", Refusal::Unknown),
            ("\"ink\"", Refusal::Unknown),
            (
                r#"{"op":"navigate","url":"https://example.com"}"#,
                Refusal::Unknown,
            ),
            (r#"{"op":"ink"}"#, Refusal::Unknown),
            (r#"{"op":"ink","on":1}"#, Refusal::Unknown),
            (r#"{"op":"ink","on":"true"}"#, Refusal::Unknown),
            (r#"{"op":"ink","on":true,"extra":1}"#, Refusal::Unknown),
            (r#"{"op":"stream","hover":true}"#, Refusal::Unknown),
            (
                r#"{"op":"stream","hover":true,"samples":null}"#,
                Refusal::Unknown,
            ),
            (
                r#"{"op":"feedback","kind":"buzz","x":1,"y":1}"#,
                Refusal::Unknown,
            ),
            (
                r#"{"op":"feedback","kind":"snap","x":"1","y":1}"#,
                Refusal::Unknown,
            ),
            (
                r#"{"op":"feedback","kind":"snap","x":1e400,"y":1}"#,
                Refusal::Unknown,
            ),
            (
                r#"{"op":"feedback","kind":"snap","x":1e8,"y":1}"#,
                Refusal::Range,
            ),
            (
                r#"{"op":"feedback","kind":"snap","x":1,"y":-1e8}"#,
                Refusal::Range,
            ),
            (r#"{"op":"INK","on":true}"#, Refusal::Unknown),
            (long.as_str(), Refusal::Shape),
        ];
        for (text, refusal) in cases {
            assert_eq!(HostCall::parse(text), Err(refusal), "{text}");
        }
    }

    #[test]
    fn the_longest_valid_message_fits() {
        let text = format!(
            r#"{{"op":"feedback","kind":"snap","x":{},"y":{}}}"#,
            -MAX_COORDINATE + 0.123_456_789_012_3,
            -MAX_COORDINATE + 0.123_456_789_012_3
        );
        assert!(text.len() <= MAX_MESSAGE_BYTES);
        assert!(HostCall::parse(&text).is_ok());
    }

    #[test]
    fn the_rate_limit_allows_a_burst_then_the_steady_rate() {
        let mut limit = RateLimit::default();
        let burst = (0..100).filter(|_| limit.allow(10.0)).count();
        assert_eq!(burst as f64, BURST);
        assert!(!limit.allow(10.0));
        // One message's worth of time later, one more passes.
        assert!(limit.allow(10.0 + 1.0 / PER_SECOND));
        assert!(!limit.allow(10.0 + 1.0 / PER_SECOND));
        // A second at the steady rate.
        let mut passed = 0;
        for step in 1..=60 {
            if limit.allow(11.0 + f64::from(step) / PER_SECOND) {
                passed += 1;
            }
        }
        assert_eq!(passed, 60);
        // Idle time refills only up to the burst.
        let refilled = (0..100).filter(|_| limit.allow(1_000.0)).count();
        assert_eq!(refilled as f64, BURST);
        // A clock that steps back refills nothing.
        assert!(!limit.allow(5.0));
    }

    #[test]
    fn ink_script_adds_or_removes_one_style() {
        let on = ink_script(true);
        assert!(on.contains("if (true)"));
        assert!(on.contains("\"zephium-ink-surface\""));
        assert!(on.contains("-webkit-touch-callout: none !important"));
        assert!(on.contains("-webkit-user-drag: none !important"));
        let off = ink_script(false);
        assert!(off.contains("if (false)"));
        assert!(off.contains("if (old) old.remove();"));
    }
}
