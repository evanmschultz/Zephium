//! The pairing link an applet's server makes:
//! `zephium-applet://pair?v=1&name=<name>&base=<https .ts.net origin>&device=<16 bytes>&secret=<32 bytes>`,
//! bytes as unpadded base64url. iOS opens it from a QR code or a tapped link,
//! or the person pastes it in Settings; either way Zephium pairs only after
//! the person confirms in a native dialog that names the applet and its
//! server. The secret is never shown, logged or repeated in an error.

use std::fmt;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use url::Url;

/// The scheme of a pairing link, in any letter case.
pub const PAIR_SCHEME: &str = "zephium-applet";
/// Longest link read, in bytes.
pub const MAX_LINK_BYTES: usize = 2048;
/// Longest applet name.
pub const MAX_NAME_CHARS: usize = 32;
/// Bytes of the device id and of the secret.
pub const DEVICE_BYTES: usize = 16;
pub const SECRET_BYTES: usize = 32;

/// Whether `scheme` is the applet pairing scheme.
pub fn is_pair_scheme(scheme: &str) -> bool {
    scheme.eq_ignore_ascii_case(PAIR_SCHEME)
}

/// A short applet name: a lower-case letter, then up to 31 lower-case
/// letters, digits or hyphens. It is also the host of `applet://<name>/`.
pub fn is_applet_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && name.len() <= MAX_NAME_CHARS
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The applet's server: one https origin on a Tailscale (`.ts.net`) name.
#[derive(Clone, PartialEq, Eq)]
pub struct Base {
    host: String,
    port: Option<u16>,
}

impl Base {
    /// Reads an https origin on a `.ts.net` name with no login, path,
    /// query or fragment. A trailing slash is allowed.
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        let url = Url::parse(text).map_err(|_| LinkError::Base("is not an address"))?;
        if url.scheme() != "https" {
            return Err(LinkError::Base("must be https"));
        }
        let Some(url::Host::Domain(host)) = url.host() else {
            return Err(LinkError::Base("must be a .ts.net name"));
        };
        let host = host.to_ascii_lowercase();
        let label = host.strip_suffix(".ts.net").unwrap_or_default();
        if label.is_empty() || label.starts_with('.') || label.ends_with('.') {
            return Err(LinkError::Base("must be a .ts.net name"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(LinkError::Base("must have no login"));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(LinkError::Base("must have no query or fragment"));
        }
        if url.path() != "/" {
            return Err(LinkError::Base("must be an origin with no path"));
        }
        Ok(Self {
            host,
            port: url.port(),
        })
    }

    /// Any https host and port: an outside AI connection's server, which
    /// `connections::OutsideBase::parse` checked. Never an applet's server.
    pub(crate) fn outside(host: String, port: Option<u16>) -> Self {
        Self { host, port }
    }

    /// The name, without the port.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port.unwrap_or(443)
    }

    /// The HTTP Host header value: the name, and the port when not 443.
    pub fn authority(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// `https://<authority>`, with no trailing slash.
    pub fn origin(&self) -> String {
        format!("https://{}", self.authority())
    }
}

impl fmt::Debug for Base {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.origin())
    }
}

/// A device secret: never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; SECRET_BYTES]);

impl Secret {
    pub fn from_bytes(bytes: [u8; SECRET_BYTES]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; SECRET_BYTES] {
        &self.0
    }

    /// As the link and the registry write it.
    pub fn encoded(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    pub fn decode(text: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        Some(Self(bytes.try_into().ok()?))
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// One applet pairing: its name, its server, and this device's id and secret
/// there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppletLink {
    pub name: String,
    pub base: Base,
    pub device: String,
    pub secret: Secret,
}

/// Why a link cannot pair. The words never hold the secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("this is not a Zephium applet pairing link")]
    NotALink,
    #[error("the pairing link is too long")]
    TooLong,
    #[error("the pairing link is version {0}, and this Zephium reads version 1")]
    Version(String),
    #[error("the pairing link misses its {0}")]
    Missing(&'static str),
    #[error("the pairing link has a part this Zephium does not know")]
    Unknown,
    #[error("the pairing link gives its {0} twice")]
    Twice(&'static str),
    #[error("the applet's name is not a short lower-case name")]
    Name,
    #[error("the applet's server address {0}")]
    Base(&'static str),
    #[error("the pairing link's device id is not 16 bytes")]
    Device,
    #[error("the pairing link's secret is not 32 bytes")]
    Secret,
}

const KEYS: [&str; 5] = ["v", "name", "base", "device", "secret"];

impl AppletLink {
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        let text = text.trim();
        if text.len() > MAX_LINK_BYTES {
            return Err(LinkError::TooLong);
        }
        let url = Url::parse(text).map_err(|_| LinkError::NotALink)?;
        if !is_pair_scheme(url.scheme())
            || url.host_str() != Some("pair")
            || !matches!(url.path(), "" | "/")
            || url.fragment().is_some()
        {
            return Err(LinkError::NotALink);
        }
        let mut values: [Option<String>; 5] = Default::default();
        for (key, value) in url.query_pairs() {
            let index = KEYS
                .iter()
                .position(|k| *k == key)
                .ok_or(LinkError::Unknown)?;
            if values[index].is_some() {
                return Err(LinkError::Twice(KEYS[index]));
            }
            values[index] = Some(value.into_owned());
        }
        let [v, name, base, device, secret] = values;
        let v = v.ok_or(LinkError::Missing("version"))?;
        if v != "1" {
            let shown: String = v.chars().take(8).collect();
            return Err(LinkError::Version(shown));
        }
        let name = name.ok_or(LinkError::Missing("name"))?;
        if !is_applet_name(&name) {
            return Err(LinkError::Name);
        }
        let base = Base::parse(&base.ok_or(LinkError::Missing("server address"))?)?;
        let device = device.ok_or(LinkError::Missing("device id"))?;
        let device_bytes = URL_SAFE_NO_PAD
            .decode(&device)
            .map_err(|_| LinkError::Device)?;
        if device_bytes.len() != DEVICE_BYTES {
            return Err(LinkError::Device);
        }
        let secret = Secret::decode(&secret.ok_or(LinkError::Missing("secret"))?)
            .ok_or(LinkError::Secret)?;
        Ok(Self {
            name,
            base,
            device,
            secret,
        })
    }

    /// The link again, as its server made it.
    pub fn to_link_string(&self) -> String {
        let mut url = Url::parse("zephium-applet://pair").expect("a fixed valid address");
        url.query_pairs_mut()
            .append_pair("v", "1")
            .append_pair("name", &self.name)
            .append_pair("base", &self.base.origin())
            .append_pair("device", &self.device)
            .append_pair("secret", &self.secret.encoded());
        url.into()
    }
}

/// The newest applet pairing address among `urls` iOS opened.
pub fn read_opened<'a>(
    urls: impl IntoIterator<Item = &'a str>,
) -> Option<Result<AppletLink, LinkError>> {
    let url = urls
        .into_iter()
        .filter(|url| {
            url.split_once(':')
                .is_some_and(|(scheme, _)| is_pair_scheme(scheme))
        })
        .last()?;
    Some(AppletLink::parse(url))
}

pub const CONFIRM_BUTTON: &str = "Add";
pub const CANCEL_BUTTON: &str = "Cancel";
pub const OK_BUTTON: &str = "OK";
pub const REFUSED_TITLE: &str = "This link cannot add an applet";
/// The start of the notice when a move to another server stops because the
/// applet's outside AI connection keys could not all be removed.
pub const KEYS_NOT_REMOVED: &str =
    "The applet was not moved: its AI connection keys could not all be removed";

/// The confirm dialog's title.
pub fn confirm_title(link: &AppletLink) -> String {
    format!("Add the applet \u{201c}{}\u{201d}?", link.name)
}

/// Whether confirming `link` moves an applet already paired here (`before`)
/// to another server. That server's page would read every note kept here,
/// so the dialog says so and its button is styled as destructive.
pub fn moves_server(link: &AppletLink, before: Option<&AppletLink>) -> bool {
    before.is_some_and(|before| before.base != link.base)
}

/// The confirm dialog's message. `before` is the present pairing of this
/// name, if there is one.
pub fn confirm_message(link: &AppletLink, before: Option<&AppletLink>) -> String {
    let server = link.base.authority();
    let mut message = format!(
        "It runs from a copy kept on this device and syncs its notes with {server} over Tailscale."
    );
    match before {
        Some(before) if moves_server(link, Some(before)) => message.push_str(&format!(
            " This moves {name} from {old} to {server}. {server} then gets every note of \
             {name} kept on this device, and its outside AI connections and their keys are \
             removed. Add it only if {server} is your own server.",
            name = link.name,
            old = before.base.authority(),
        )),
        Some(_) => message.push_str(
            " This replaces the present pairing of this applet. Its notes stay on this device \
             and sync with the new pairing.",
        ),
        None => {}
    }
    message
}

/// Why a link was refused, as a sentence, and what to do.
pub fn refused_message(error: &LinkError) -> String {
    let reason = error.to_string();
    let mut chars = reason.chars();
    let reason = chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect::<String>()
    });
    format!("{reason}. Make a new pairing link on the applet's server and open it again.")
}

/// The chrome's notice once the pairing is kept.
pub fn paired_notice(link: &AppletLink) -> String {
    format!("Added {}. Open it from Settings, Applets.", link.name)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const DEVICE: &str = "AAECAwQFBgcICQoLDA0ODw";
    pub(crate) const SECRET: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    pub(crate) fn link_text(name: &str, base: &str) -> String {
        format!(
            "zephium-applet://pair?v=1&name={name}&base={}&device={DEVICE}&secret={SECRET}",
            url::form_urlencoded::byte_serialize(base.as_bytes()).collect::<String>()
        )
    }

    pub(crate) fn sample() -> AppletLink {
        AppletLink::parse(&link_text("lara", "https://mac.tail1.ts.net")).unwrap()
    }

    #[test]
    fn a_link_from_the_server_parses() {
        let link = sample();
        assert_eq!(link.name, "lara");
        assert_eq!(link.base.origin(), "https://mac.tail1.ts.net");
        assert_eq!(link.base.authority(), "mac.tail1.ts.net");
        assert_eq!(link.base.port(), 443);
        assert_eq!(link.device, DEVICE);
        assert_eq!(link.secret.bytes()[31], 31);
        // What lara-delat's buildPairLink makes: URLSearchParams encoding.
        let lara = "zephium-applet://pair?v=1&name=lara&base=https%3A%2F%2Fmac.tail1.ts.net%3A8443&device=AAECAwQFBgcICQoLDA0ODw&secret=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        let link = AppletLink::parse(lara).unwrap();
        assert_eq!(link.base.origin(), "https://mac.tail1.ts.net:8443");
        assert_eq!(AppletLink::parse(&link.to_link_string()).unwrap(), link);
    }

    #[test]
    fn bad_links_are_refused_with_a_reason() {
        let swap =
            |from: &str, to: &str| link_text("lara", "https://mac.tail1.ts.net").replace(from, to);
        let cases: Vec<(String, LinkError)> = vec![
            ("https://example.com/".into(), LinkError::NotALink),
            ("zephium-sync://pair?v=1".into(), LinkError::NotALink),
            (swap("://pair?", "://other?"), LinkError::NotALink),
            (swap("v=1", "v=2"), LinkError::Version("2".into())),
            (swap("v=1&", ""), LinkError::Missing("version")),
            (swap("&secret=", "&x=1&secret="), LinkError::Unknown),
            (
                swap("name=lara", "name=lara&name=lara"),
                LinkError::Twice("name"),
            ),
            (swap("name=lara", "name=Lara"), LinkError::Name),
            (swap("name=lara", "name=1ara"), LinkError::Name),
            (
                link_text("lara", "http://mac.tail1.ts.net"),
                LinkError::Base("must be https"),
            ),
            (
                link_text("lara", "https://example.com"),
                LinkError::Base("must be a .ts.net name"),
            ),
            (
                link_text("lara", "https://.ts.net"),
                LinkError::Base("must be a .ts.net name"),
            ),
            (
                link_text("lara", "https://100.64.0.1"),
                LinkError::Base("must be a .ts.net name"),
            ),
            (
                link_text("lara", "https://a:b@mac.tail1.ts.net"),
                LinkError::Base("must have no login"),
            ),
            (
                link_text("lara", "https://mac.tail1.ts.net/lara"),
                LinkError::Base("must be an origin with no path"),
            ),
            (
                link_text("lara", "https://mac.tail1.ts.net/?q=1"),
                LinkError::Base("must have no query or fragment"),
            ),
            (swap(DEVICE, "AAEC"), LinkError::Device),
            (swap(SECRET, "AAEC"), LinkError::Secret),
            (swap(SECRET, &format!("{SECRET}A")), LinkError::Secret),
            (
                format!(
                    "{}{}",
                    swap("", ""),
                    "&p=".to_owned() + &"x".repeat(MAX_LINK_BYTES)
                ),
                LinkError::TooLong,
            ),
        ];
        for (text, want) in cases {
            let got = AppletLink::parse(&text).unwrap_err();
            assert_eq!(got, want, "{text}");
            assert!(!got.to_string().contains(SECRET));
        }
    }

    #[test]
    fn names_are_short_lower_case_words() {
        for (name, ok) in [
            ("lara", true),
            ("a", true),
            ("lara-2", true),
            ("", false),
            ("2lara", false),
            ("Lara", false),
            ("la ra", false),
            ("la_ra", false),
            (&"a".repeat(32), true),
            (&"a".repeat(33), false),
        ] {
            assert_eq!(is_applet_name(name), ok, "{name}");
        }
    }

    #[test]
    fn the_newest_pairing_address_wins_and_others_are_not_ours() {
        let good = link_text("lara", "https://mac.tail1.ts.net");
        assert!(read_opened(["https://example.com/"]).is_none());
        assert!(read_opened([good.as_str()]).unwrap().is_ok());
        let upper = good.replacen("zephium-applet", "ZEPHIUM-APPLET", 1);
        assert!(read_opened([upper.as_str()]).unwrap().is_ok());
        assert!(read_opened([good.as_str(), "zephium-applet://x"])
            .unwrap()
            .is_err());
        assert!(read_opened(["zephium-sync://pair?v=1"]).is_none());
    }

    #[test]
    fn the_dialog_names_the_applet_and_server_and_never_the_secret() {
        let link = sample();
        assert_eq!(confirm_title(&link), "Add the applet \u{201c}lara\u{201d}?");
        let first = confirm_message(&link, None);
        assert_eq!(
            first,
            "It runs from a copy kept on this device and syncs its notes with mac.tail1.ts.net over Tailscale."
        );
        let again = confirm_message(&link, Some(&link));
        assert!(again.contains("replaces the present pairing"));
        assert!(!moves_server(&link, Some(&link)) && !moves_server(&link, None));
        // A link to another server under the same name says where the notes go.
        let other =
            AppletLink::parse(&link_text("lara", "https://other.tail2.ts.net:8443")).unwrap();
        let moved = confirm_message(&other, Some(&link));
        assert!(moves_server(&other, Some(&link)));
        assert!(
            moved.contains("moves lara from mac.tail1.ts.net to other.tail2.ts.net:8443"),
            "{moved}"
        );
        assert!(!moved.contains("replaces the present pairing"));
        for text in [
            first,
            again,
            moved,
            paired_notice(&link),
            format!("{link:?}"),
        ] {
            assert!(!text.contains(SECRET), "{text}");
        }
        assert_eq!(
            refused_message(&LinkError::Secret),
            "The pairing link's secret is not 32 bytes. Make a new pairing link on the applet's server and open it again."
        );
    }
}
