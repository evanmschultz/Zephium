//! Linking a new device: a pairing that waits for its device, and the link
//! (shown as a QR code) that carries the device's secret to it.
//!
//! A link is made for one person holding one device. The first device that
//! asks with it holds it (another asking with it is refused and blocks the
//! approval); the device links only once the owner approves it on the Mac,
//! after checking both screens show the same code. A code nobody used, or a
//! request nobody approved, is refused and removed after [`LINK_TTL_SECS`].
//! The link text holds the secret: it is handed to whoever shows it and
//! never logged here.

use std::net::IpAddr;

use zeroize::Zeroizing;

use crate::client::{LinkError, PairingLink};
use crate::sidecar::{Sidecar, SidecarError, LINK_TTL_SECS, MAX_DEVICES, MAX_DEVICE_NAME_CHARS};

/// A pairing made and waiting for its device.
pub struct LinkCode {
    pub device_id: String,
    /// The name as kept, trimmed.
    pub name: String,
    /// The `zephium-sync://pair?...` link. It carries the device secret.
    pub link: Zeroizing<String>,
    /// When an unused link stops working, in Unix seconds.
    pub expires_at: i64,
}

impl std::fmt::Debug for LinkCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkCode")
            .field("device_id", &self.device_id)
            .field("name", &self.name)
            .field("link", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("a device name has 1 to 64 printable characters")]
    Name,
    #[error("a device with that name is already linked")]
    Taken,
    #[error("16 devices are already linked; remove one first")]
    Full,
    #[error("this Mac has no tailnet address: open Tailscale and sign in")]
    NoAddress,
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error(transparent)]
    Sidecar(#[from] SidecarError),
}

/// Whether `name` is a device name the sidecar keeps, once trimmed.
pub fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.chars().count() <= MAX_DEVICE_NAME_CHARS
        && !name.chars().any(char::is_control)
}

/// Whether `name` matches one of `taken`, ignoring case and outer spaces.
pub fn name_taken<'a>(name: &str, taken: impl IntoIterator<Item = &'a str>) -> bool {
    let name = name.trim().to_lowercase();
    taken
        .into_iter()
        .any(|other| other.trim().to_lowercase() == name)
}

/// A name for the next device that no device has: iPhone, iPad, iPhone 2,
/// iPad 2 and so on.
pub fn suggest_name<'a>(taken: impl IntoIterator<Item = &'a str> + Clone) -> String {
    (1..)
        .flat_map(|n| {
            ["iPhone", "iPad"].map(move |kind| {
                if n == 1 {
                    kind.to_owned()
                } else {
                    format!("{kind} {n}")
                }
            })
        })
        .find(|name| !name_taken(name, taken.clone()))
        .unwrap_or_default()
}

/// Makes a waiting pairing for a device called `name` and its link naming
/// this Mac by `host` and `ips` at `port`.
pub fn create(
    sidecar: &Sidecar,
    name: &str,
    host: Option<String>,
    ips: Vec<IpAddr>,
    port: u16,
    now: i64,
) -> Result<LinkCode, CreateError> {
    if !valid_name(name) {
        return Err(CreateError::Name);
    }
    if host.is_none() && ips.is_empty() {
        return Err(CreateError::NoAddress);
    }
    let devices = sidecar.devices()?;
    if name_taken(name, devices.iter().map(|device| device.name.as_str())) {
        return Err(CreateError::Taken);
    }
    if devices.len() >= MAX_DEVICES {
        return Err(CreateError::Full);
    }
    let mac_id = sidecar.mac_id()?;
    let device = sidecar.add_pending_device(name, now)?;
    let link = match PairingLink::new(mac_id, device.id.clone(), host, ips, port, &device.secret) {
        Ok(link) => link,
        Err(error) => {
            let _ = sidecar.cancel_link(&device.id);
            return Err(error.into());
        }
    };
    Ok(LinkCode {
        device_id: device.id,
        name: name.trim().to_owned(),
        link: link.to_link_string(),
        expires_at: now.saturating_add(LINK_TTL_SECS),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::LinkState;

    #[test]
    fn suggestions_skip_names_already_used_in_any_case() {
        let cases: [(&[&str], &str); 5] = [
            (&[], "iPhone"),
            (&["iphone"], "iPad"),
            (&["iPhone", " IPAD "], "iPhone 2"),
            (&["iPhone", "iPad", "iPhone 2"], "iPad 2"),
            (&["Work phone"], "iPhone"),
        ];
        for (taken, expected) in cases {
            assert_eq!(suggest_name(taken.iter().copied()), expected, "{taken:?}");
        }
    }

    #[test]
    fn names_are_checked_before_anything_is_made() {
        let sidecar = Sidecar::in_memory().unwrap();
        let ip: IpAddr = "100.64.0.1".parse().unwrap();
        let make = |name: &str, ips: Vec<IpAddr>| create(&sidecar, name, None, ips, 47821, 100);
        let first = make("  iPhone ", vec![ip]).unwrap();
        assert_eq!(first.name, "iPhone");
        assert_eq!(first.expires_at, 100 + LINK_TTL_SECS);
        assert!(matches!(make("IPHONE", vec![ip]), Err(CreateError::Taken)));
        assert!(matches!(make("", vec![ip]), Err(CreateError::Name)));
        assert!(matches!(make("a\tb", vec![ip]), Err(CreateError::Name)));
        assert!(matches!(
            make(&"x".repeat(MAX_DEVICE_NAME_CHARS + 1), vec![ip]),
            Err(CreateError::Name)
        ));
        assert!(matches!(make("iPad", vec![]), Err(CreateError::NoAddress)));
        let loopback_only_in_tests: IpAddr = "192.168.1.2".parse().unwrap();
        assert!(matches!(
            make("iPad", vec![loopback_only_in_tests]),
            Err(CreateError::Link(_))
        ));
        assert_eq!(
            sidecar.devices().unwrap().len(),
            1,
            "refusals leave nothing"
        );
        for n in 2..=MAX_DEVICES {
            make(&format!("phone {n}"), vec![ip]).unwrap();
        }
        assert!(matches!(make("one more", vec![ip]), Err(CreateError::Full)));
    }

    #[test]
    fn a_link_carries_its_waiting_device_and_secret() {
        let sidecar = Sidecar::in_memory().unwrap();
        let code = create(
            &sidecar,
            "iPad",
            Some("mac.tail1234.ts.net".into()),
            vec!["100.64.0.1".parse().unwrap()],
            47821,
            100,
        )
        .unwrap();
        let link = PairingLink::parse(&code.link).unwrap();
        assert_eq!(link.device_id, code.device_id);
        assert_eq!(link.mac_id, sidecar.mac_id().unwrap());
        assert_eq!(link.host.as_deref(), Some("mac.tail1234.ts.net"));
        assert_eq!(
            link.secret(),
            sidecar
                .device_secret(&code.device_id)
                .unwrap()
                .unwrap()
                .as_slice()
        );
        assert_eq!(
            sidecar.link_state(&code.device_id, 100).unwrap(),
            LinkState::Waiting {
                expires_at: code.expires_at
            }
        );
        assert!(
            !format!("{code:?}").contains("secret="),
            "never in debug output"
        );
    }
}
