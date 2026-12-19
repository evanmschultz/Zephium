//! The applet bridge: a web app a person pairs (such as the study app Lära)
//! runs inside Zephium from a copy kept on the device, keeps its notes in a
//! local change log, and syncs them with its own server over Tailscale HTTPS.
//!
//! Everything here is plain data and files, tested on any host; the iOS glue
//! is in `crates/zephium-mobile/src/app/applet_*.rs`, which reaches this crate
//! as `zephium_mobile::applet`.
//!
//! - [`link`]: the `zephium-applet://pair?...` link and the words of its dialog.
//! - [`registry`]: the paired applets and where each one's files live.
//! - [`manifest`] and [`copy`]: the applet's files, fetched, checked and
//!   swapped in whole, then served at `applet://<name>/`.
//! - [`store`]: the change log, the blobs and the small local values.
//! - [`wire`] and [`net`]: the signed sync messages and the HTTPS they ride on.
//! - [`sync`]: one sync round.
//! - [`calls`]: what the applet's page may ask through `window.appletHost`.
//! - [`connections`]: the outside AI connections an applet may use when its
//!   own server is off.
//!
//! `BRIDGE.md` here is the page-facing contract of `window.appletHost`.
//!
//! Data safety is the point: a note the page wrote is durable before the page
//! hears so, is never deleted until the person removes the applet, and no
//! server answer, cut connection or broken sync state can take it away.

pub mod calls;
pub mod connections;
pub mod copy;
#[cfg(target_vendor = "apple")]
mod device_clock;
pub mod files;
pub mod link;
pub mod manifest;
pub mod net;
pub mod registry;
pub mod store;
pub mod sync;
pub mod wire;

#[cfg(target_vendor = "apple")]
pub use device_clock::DeviceClock;

#[cfg(test)]
mod fake_server;
#[cfg(test)]
mod scenario_tests;

/// The scheme an applet's page is served under: `applet://<name>/`.
pub const APPLET_SCHEME: &str = "applet";

/// The website data store an applet's page keeps its storage in, on a host
/// that gives each applet one (the Mac): one for each applet and server, so
/// a page from a new server never reads what the old server's page kept.
pub fn store_id(name: &str, origin: &str) -> [u8; 16] {
    let mut input = Vec::with_capacity(32 + name.len() + origin.len());
    input.extend_from_slice(b"zephium-applet-store\0");
    input.extend_from_slice(name.as_bytes());
    input.push(0);
    input.extend_from_slice(origin.as_bytes());
    let digest = ring::digest::digest(&ring::digest::SHA256, &input);
    let mut id = [0; 16];
    id.copy_from_slice(&digest.as_ref()[..16]);
    id
}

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
/// app loads it (`expected`: the view's [`TabApplets::is_expected`]), the
/// applet itself navigates, or history steps back to it. A web page cannot
/// send a tab to an applet, nor frame one. The app's load is never judged by
/// its source frame: a page with an opaque origin (one sandboxed by its own
/// CSP) reads as blank there.
pub fn admits_navigation(
    url: &str,
    paired: impl Fn(&str) -> bool,
    main_frame: Option<bool>,
    kind: NavKind,
    source: Option<(&str, &str, bool)>,
    expected: bool,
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
    match main_frame {
        Some(true) => from_itself || expected || kind == NavKind::History,
        Some(false) => from_itself,
        None => false,
    }
}

/// What one tab's page view knows of applets, to judge its navigations and
/// its `applet:` requests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TabApplets {
    /// The applet the view's committed document is, if it is one.
    shown: Option<String>,
    /// An applet address the app itself loads in the view, until the next
    /// document commits.
    expected: Option<String>,
    /// The applet a main-frame navigation was admitted to, until the next
    /// document commits.
    loading: Option<String>,
}

impl TabApplets {
    pub fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }

    /// The app is about to load `url` in the view.
    pub fn expect(&mut self, url: &str) {
        self.expected = is_applet_url(url).then(|| url.to_owned());
    }

    pub fn is_expected(&self, url: &str) -> bool {
        self.expected.as_deref() == Some(url)
    }

    /// A main-frame navigation to `url` was admitted.
    pub fn admitted(&mut self, url: &str) {
        self.loading = applet_name_of(url);
    }

    /// The view committed a new main-frame document at `url`.
    pub fn committed(&mut self, url: &str) {
        self.shown = applet_name_of(url);
        self.expected = None;
        self.loading = None;
    }

    /// Whether the view may get applet `name`'s files: its document is
    /// that applet, or is about to be. A web page's request is refused, so
    /// it can neither probe which applets are paired nor start a fetch.
    pub fn serves(&self, name: &str) -> bool {
        self.shown.as_deref() == Some(name) || self.loading.as_deref() == Some(name)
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
            bool,
        );
        let cases: [Case<'_>; 15] = [
            (
                "the app's own load",
                url,
                Some(true),
                NavKind::Page,
                None,
                true,
                true,
            ),
            (
                "the app's own load from a blank tab",
                url,
                Some(true),
                NavKind::Page,
                Some(("about", "", true)),
                true,
                true,
            ),
            (
                "a page with an opaque origin in the main frame",
                url,
                Some(true),
                NavKind::Page,
                Some(("", "", true)),
                false,
                false,
            ),
            (
                "a blank main frame the app did not load into",
                url,
                Some(true),
                NavKind::Page,
                Some(("about", "", true)),
                false,
                false,
            ),
            (
                "no source the app did not load",
                url,
                Some(true),
                NavKind::Page,
                None,
                false,
                false,
            ),
            (
                "a sandboxed frame of a page",
                url,
                Some(true),
                NavKind::Page,
                Some(("", "", false)),
                false,
                false,
            ),
            (
                "a link inside the applet",
                "applet://lara/hand.html",
                Some(true),
                NavKind::Page,
                Some(("applet", "lara", false)),
                false,
                true,
            ),
            (
                "its own frame",
                url,
                Some(false),
                NavKind::Page,
                Some(("applet", "lara", false)),
                false,
                true,
            ),
            (
                "history",
                url,
                Some(true),
                NavKind::History,
                Some(("https", "evil.example", true)),
                false,
                true,
            ),
            (
                "a web page's link",
                url,
                Some(true),
                NavKind::Page,
                Some(("https", "evil.example", true)),
                false,
                false,
            ),
            (
                "a web page's frame, even at an address the app loads",
                url,
                Some(false),
                NavKind::Page,
                Some(("https", "evil.example", true)),
                true,
                false,
            ),
            (
                "another applet's frame",
                url,
                Some(false),
                NavKind::Page,
                Some(("applet", "other", false)),
                false,
                false,
            ),
            ("a new window", url, None, NavKind::Page, None, true, false),
            (
                "not paired",
                "applet://other/",
                Some(true),
                NavKind::Page,
                None,
                true,
                false,
            ),
            (
                "not an applet",
                "https://lara/",
                Some(true),
                NavKind::Page,
                None,
                true,
                false,
            ),
        ];
        for (name, url, main, kind, source, expected, want) in cases {
            assert_eq!(
                admits_navigation(url, paired, main, kind, source, expected),
                want,
                "{name}"
            );
        }
    }

    #[test]
    fn a_tab_gets_an_applet_s_files_only_while_it_shows_or_opens_it() {
        let mut tab = TabApplets::default();
        assert!(!tab.serves("lara"));
        // A web page in the tab asks for an applet's file: refused.
        tab.committed("https://evil.example/");
        assert!(!tab.serves("lara") && tab.shown().is_none());
        // The app opens the applet: its address is expected, then admitted.
        tab.expect("applet://lara/");
        assert!(tab.is_expected("applet://lara/"));
        assert!(!tab.is_expected("applet://lara/other.html"));
        assert!(!tab.serves("lara"));
        tab.admitted("applet://lara/");
        assert!(tab.serves("lara") && !tab.serves("other"));
        tab.committed("applet://lara/");
        assert_eq!(tab.shown(), Some("lara"));
        assert!(tab.serves("lara") && !tab.is_expected("applet://lara/"));
        // The tab goes to a web page: that page gets nothing of lara.
        tab.committed("https://evil.example/");
        assert!(!tab.serves("lara"));
        // A load of a web address replaces an expected applet address.
        tab.expect("applet://lara/");
        tab.expect("https://example.com/");
        assert!(!tab.is_expected("applet://lara/"));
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

    #[test]
    fn each_applet_and_server_has_a_store_of_its_own() {
        let lara = store_id("lara", "https://mac.tail1.ts.net");
        assert_eq!(lara, store_id("lara", "https://mac.tail1.ts.net"));
        assert_ne!(lara, store_id("lara", "https://other.tail1.ts.net"));
        assert_ne!(lara, store_id("notes", "https://mac.tail1.ts.net"));
        // The parts cannot run into each other.
        assert_ne!(store_id("ab", "c"), store_id("a", "bc"));
        assert_ne!(lara, [0; 16]);
    }
}
