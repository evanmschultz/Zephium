//! The applet bridge: a web app a person pairs (such as the study app Lära)
//! runs inside Zephium from a copy kept on the device, keeps its notes in a
//! local change log, and syncs them with its own server over Tailscale HTTPS.
//!
//! Everything here is plain data and files, tested on any host; the iOS glue
//! is in `app/applet_*.rs`.
//!
//! - [`link`]: the `zephium-applet://pair?...` link and the words of its dialog.
//! - [`registry`]: the paired applets and where each one's files live.
//! - [`manifest`] and [`copy`]: the applet's files, fetched, checked and
//!   swapped in whole, then served at `applet://<name>/`.
//! - [`store`]: the change log, the blobs and the small local values.
//! - [`wire`] and [`net`]: the signed sync messages and the HTTPS they ride on.
//! - [`sync`]: one sync round.
//! - [`calls`]: what the applet's page may ask through `window.appletHost`.
//!
//! Data safety is the point: a note the page wrote is durable before the page
//! hears so, is never deleted until the person removes the applet, and no
//! server answer, cut connection or broken sync state can take it away.

pub mod calls;
pub mod copy;
pub mod link;
pub mod manifest;
pub mod net;
pub mod registry;
pub mod store;
pub mod sync;
pub mod wire;

#[cfg(test)]
mod fake_server;
#[cfg(test)]
mod scenario_tests;

/// The scheme an applet's page is served under: `applet://<name>/`.
pub const APPLET_SCHEME: &str = "applet";

/// Whether `url` is an applet page address, `applet://<name>/...`.
pub fn is_applet_url(url: &str) -> bool {
    applet_name_of(url).is_some()
}

/// The applet a page address names, if it is an applet address.
pub fn applet_name_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case(APPLET_SCHEME) {
        return None;
    }
    let host = parsed.host_str()?;
    link::is_applet_name(host).then(|| host.to_owned())
}

/// What caused a navigation to an applet address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKind {
    /// A link, a form, or a script setting the address.
    Page,
    /// A step through history or a reload of a page already admitted.
    History,
}

/// Whether a page view may load applet address `url`: only a paired applet,
/// only in a main frame (or a frame of that same applet), and only when the
/// app loads it, the applet itself navigates, or history steps back to it. A
/// web page cannot send a tab to an applet, nor frame one.
pub fn admits_navigation(
    url: &str,
    paired: impl Fn(&str) -> bool,
    main_frame: Option<bool>,
    kind: NavKind,
    source: Option<(&str, &str, bool)>,
) -> bool {
    let Some(name) = applet_name_of(url) else {
        return false;
    };
    if !paired(&name) {
        return false;
    }
    let from_itself = source.is_some_and(|(scheme, host, _)| {
        scheme.eq_ignore_ascii_case(APPLET_SCHEME) && host == name
    });
    // The app's own load comes from no frame, or from the tab's blank main
    // frame; a frame with an opaque origin (a sandboxed frame) also reads as
    // blank, so only a main frame counts.
    let from_app = source.is_none_or(|(scheme, _, main)| {
        main && (scheme.is_empty() || scheme.eq_ignore_ascii_case("about"))
    });
    match main_frame {
        Some(true) => from_itself || from_app || kind == NavKind::History,
        Some(false) => from_itself,
        None => false,
    }
}

/// One paired applet as the chrome's Settings show it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppletInfo {
    pub name: String,
    /// The server's name and port, as a person reads it.
    pub server: String,
    /// Epoch milliseconds of the last sync round that finished.
    pub last_sync_at: Option<u64>,
    pub last_error: Option<String>,
    pub pending_entries: u64,
    pub pending_blobs: u64,
    pub syncing: bool,
    /// A copy of the applet is on this device, so it opens offline.
    pub ready: bool,
}

/// Milliseconds since the Unix epoch.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// The system clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

/// Lower-case hex of SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// 64 lower-case hex digits.
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applet_addresses_name_their_applet() {
        let cases = [
            ("applet://lara/", Some("lara")),
            ("applet://lara/assets/a.js?x=1", Some("lara")),
            ("APPLET://lara/", Some("lara")),
            ("applet://Lara/", None),
            ("applet://-x/", None),
            ("https://lara/", None),
            ("applet:lara", None),
            ("zephium-applet://pair?v=1", None),
        ];
        for (url, want) in cases {
            assert_eq!(applet_name_of(url).as_deref(), want, "{url}");
        }
    }

    #[test]
    fn only_the_app_or_the_applet_itself_opens_an_applet() {
        let paired = |name: &str| name == "lara";
        let url = "applet://lara/";
        type Case<'a> = (
            &'a str,
            &'a str,
            Option<bool>,
            NavKind,
            Option<(&'a str, &'a str, bool)>,
            bool,
        );
        let cases: [Case<'_>; 12] = [
            (
                "the app's own load",
                url,
                Some(true),
                NavKind::Page,
                None,
                true,
            ),
            (
                "from a blank tab",
                url,
                Some(true),
                NavKind::Page,
                Some(("about", "", true)),
                true,
            ),
            (
                "a sandboxed frame of a page",
                url,
                Some(true),
                NavKind::Page,
                Some(("", "", false)),
                false,
            ),
            (
                "a link inside the applet",
                "applet://lara/hand.html",
                Some(true),
                NavKind::Page,
                Some(("applet", "lara", false)),
                true,
            ),
            (
                "its own frame",
                url,
                Some(false),
                NavKind::Page,
                Some(("applet", "lara", false)),
                true,
            ),
            (
                "history",
                url,
                Some(true),
                NavKind::History,
                Some(("https", "evil.example", true)),
                true,
            ),
            (
                "a web page's link",
                url,
                Some(true),
                NavKind::Page,
                Some(("https", "evil.example", true)),
                false,
            ),
            (
                "a web page's frame",
                url,
                Some(false),
                NavKind::Page,
                Some(("https", "evil.example", true)),
                false,
            ),
            (
                "another applet's frame",
                url,
                Some(false),
                NavKind::Page,
                Some(("applet", "other", false)),
                false,
            ),
            ("a new window", url, None, NavKind::Page, None, false),
            (
                "not paired",
                "applet://other/",
                Some(true),
                NavKind::Page,
                None,
                false,
            ),
            (
                "not an applet",
                "https://lara/",
                Some(true),
                NavKind::Page,
                None,
                false,
            ),
        ];
        for (name, url, main, kind, source, want) in cases {
            assert_eq!(
                admits_navigation(url, paired, main, kind, source),
                want,
                "{name}"
            );
        }
    }

    #[test]
    fn sha256_is_lower_case_hex() {
        let hash = sha256_hex(b"abc");
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(is_sha256_hex(&hash));
        assert!(!is_sha256_hex(&hash.to_uppercase()));
        assert!(!is_sha256_hex(&hash[1..]));
    }
}
