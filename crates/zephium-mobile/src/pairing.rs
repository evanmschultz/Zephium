//! Pairing by a link the system opens. The Camera app opens the
//! `zephium-sync://pair?...` link of the QR code the Mac app shows under
//! Settings > Sync > Link a device. Any web page can open such a link too, so the app pairs only
//! after the person taps Pair in a dialog that names the Mac. A link holds
//! the device secret: the words here name the Mac and never repeat the link.

use zephium_sync::client::{LinkError, PairingLink, LINK_SCHEME};

/// Longest Mac name a dialog shows, in characters.
const MAX_MAC_NAME_CHARS: usize = 80;

pub const CONFIRM_TITLE: &str = "Pair with your Mac?";
pub const PAIR_BUTTON: &str = "Pair";
pub const CANCEL_BUTTON: &str = "Cancel";
pub const REFUSED_TITLE: &str = "This code cannot pair Zephium";
pub const OK_BUTTON: &str = "OK";

/// What an address the system opened asks for.
#[derive(Debug)]
pub enum Opened {
    /// A valid link: ask the person before pairing.
    Pair(PairingLink),
    /// A pairing address that cannot be used: say so and do nothing.
    Refused(LinkError),
}

/// The pairing scheme, in any letter case.
pub fn is_pairing_scheme(scheme: &str) -> bool {
    scheme.eq_ignore_ascii_case(LINK_SCHEME)
}

/// The newest pairing address among `urls`; other schemes are not ours.
pub fn read_opened<'a>(urls: impl IntoIterator<Item = &'a str>) -> Option<Opened> {
    let url = urls
        .into_iter()
        .filter(|url| {
            url.split_once(':')
                .is_some_and(|(scheme, _)| is_pairing_scheme(scheme))
        })
        .last()?;
    Some(match PairingLink::parse(url) {
        Ok(link) => Opened::Pair(link),
        Err(error) => Opened::Refused(error),
    })
}

/// The Mac a link names, as a person reads it: its MagicDNS name, or else
/// its first address.
pub fn mac_name(link: &PairingLink) -> String {
    let name = link
        .host
        .clone()
        .or_else(|| link.ips.first().map(ToString::to_string))
        .unwrap_or_else(|| "your Mac".to_owned());
    if name.chars().count() <= MAX_MAC_NAME_CHARS {
        return name;
    }
    let cut: String = name.chars().take(MAX_MAC_NAME_CHARS).collect();
    format!("{cut}…")
}

/// The confirm dialog's message; `paired` when this device already has a
/// pairing that the new one replaces.
pub fn confirm_message(link: &PairingLink, paired: bool) -> String {
    let mut message = format!(
        "Zephium will sync your history with {} over Tailscale.",
        mac_name(link)
    );
    if paired {
        message.push_str(" This replaces the present pairing.");
    }
    message
}

/// Why a pairing address was refused, and what to do.
pub fn refused_message(error: LinkError) -> String {
    let reason = error.to_string();
    let mut chars = reason.chars();
    let reason = chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect::<String>()
    });
    format!("{reason}. Show a new code on your Mac and scan it again.")
}

/// The chrome's notice once the pairing is kept.
pub fn paired_notice(link: &PairingLink) -> String {
    format!("Paired with {}. Syncing history now.", mac_name(link))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn link_text(host: &str, ips: &str) -> String {
        format!(
            "zephium-sync://pair?v=1&mac=m1&device=d1&host={host}&ips={ips}&port=47821&secret={SECRET}"
        )
    }

    fn link(host: &str, ips: &str) -> PairingLink {
        PairingLink::parse(&link_text(host, ips)).expect("a valid test link")
    }

    #[test]
    fn opened_addresses_are_read_by_scheme() {
        let good = link_text("mac.tail1234.ts.net", "");
        let cases: [(&str, Vec<String>, Option<&str>); 6] = [
            ("no address", vec![], None),
            ("another scheme", vec!["https://example.com/".into()], None),
            ("a valid link", vec![good.clone()], Some("pair")),
            (
                "upper-case scheme",
                vec![good.replacen("zephium-sync", "ZEPHIUM-SYNC", 1)],
                Some("pair"),
            ),
            (
                "a malformed link",
                vec!["zephium-sync://pair?v=1&mac=m1".into()],
                Some("refused"),
            ),
            (
                "the newest pairing address wins",
                vec![good, "mailto:a@b.c".into(), "zephium-sync://other".into()],
                Some("refused"),
            ),
        ];
        for (name, urls, want) in cases {
            let got = read_opened(urls.iter().map(String::as_str)).map(|opened| match opened {
                Opened::Pair(_) => "pair",
                Opened::Refused(_) => "refused",
            });
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn the_dialog_names_the_mac_and_never_the_secret() {
        let cases = [
            (
                "MagicDNS name, first pairing",
                link("mac.tail1234.ts.net", "100.64.0.1"),
                false,
                "Zephium will sync your history with mac.tail1234.ts.net over Tailscale.",
            ),
            (
                "address only, already paired",
                link("", "100.64.0.1"),
                true,
                "Zephium will sync your history with 100.64.0.1 over Tailscale. \
                 This replaces the present pairing.",
            ),
        ];
        for (name, link, paired, want) in cases {
            let message = confirm_message(&link, paired);
            assert_eq!(message, want, "{name}");
            assert!(!message.contains(SECRET), "{name}");
            assert!(!paired_notice(&link).contains(SECRET), "{name}");
        }
        assert_eq!(
            paired_notice(&link("mac.tail1234.ts.net", "")),
            "Paired with mac.tail1234.ts.net. Syncing history now."
        );
    }

    #[test]
    fn a_long_mac_name_is_cut() {
        let label = "a".repeat(60);
        let host = format!("{label}.{label}.ts.net");
        let name = mac_name(&link(&host, ""));
        assert_eq!(name.chars().count(), MAX_MAC_NAME_CHARS + 1);
        assert!(name.ends_with('…'));
    }

    #[test]
    fn a_refusal_says_why_as_a_sentence() {
        let cases = [
            (
                LinkError::NotALink,
                "This is not a Zephium pairing link. Show a new code on your Mac and scan it again.",
            ),
            (
                LinkError::Missing("secret"),
                "The pairing link misses its secret. Show a new code on your Mac and scan it again.",
            ),
        ];
        for (error, want) in cases {
            assert_eq!(refused_message(error), want);
        }
    }

    #[test]
    fn only_the_pairing_scheme_is_ours() {
        for (scheme, want) in [
            ("zephium-sync", true),
            ("Zephium-Sync", true),
            ("zephium", false),
            ("https", false),
            ("", false),
        ] {
            assert_eq!(is_pairing_scheme(scheme), want, "{scheme}");
        }
    }
}
