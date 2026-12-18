//! Settings › Sync: how Tailscale stands on this Mac, the sync switch, the
//! linked iPhones and iPads, and linking a new one by a QR code. The rules
//! (names, the ten-minute code, linking on first contact) live in
//! `zephium-sync`; these commands read them for the frame.
//!
//! A link carries a device secret. It goes to the dialog that shows it and
//! nowhere else: nothing here logs it.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use zephium_sync::link::CreateError;
use zephium_sync::sidecar::{Device, LinkState, Sidecar};
use zephium_sync::tailnet::{self, Presence};

/// The data folder whose `sync.sqlite` the hub serves; unset where this
/// build runs no hub, so every command answers that sync is unavailable.
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Starts the sync hub for `data_dir` and serves its Settings.
#[cfg(target_os = "macos")]
pub(crate) fn start(store: zephium_sync::SharedStore, data_dir: &Path) {
    let _ = DATA_DIR.set(data_dir.to_path_buf());
    zephium_sync::server::start(store, data_dir);
}

fn sidecar() -> Option<Sidecar> {
    DATA_DIR
        .get()
        .map(PathBuf::as_path)
        .and_then(|dir: &Path| Sidecar::open(dir).ok())
}

/// Has the hub listen, or stop, now rather than at its next scan.
fn rescan() {
    #[cfg(target_os = "macos")]
    zephium_sync::server::rescan_now();
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyncTailscale {
    /// This Mac holds a tailnet address; a device can reach it.
    Connected,
    SignedOut,
    Off,
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncDevice {
    pub(crate) id: String,
    pub(crate) name: String,
    /// When it last synced, in Unix seconds.
    #[specta(type = Option<f64>)]
    pub(crate) last_seen: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncStatus {
    /// False where this build serves no sync, such as off macOS.
    pub(crate) available: bool,
    pub(crate) enabled: bool,
    pub(crate) tailscale: SyncTailscale,
    /// This Mac as devices reach it: its MagicDNS name, or an address.
    pub(crate) mac_name: Option<String>,
    /// Linked devices; a code still waiting for its device is not one.
    pub(crate) devices: Vec<SyncDevice>,
    /// A name no device has, to offer for the next one.
    pub(crate) suggested_name: String,
    /// Every device slot is taken.
    pub(crate) full: bool,
}

impl SyncStatus {
    fn unavailable() -> Self {
        Self {
            available: false,
            enabled: false,
            tailscale: SyncTailscale::Missing,
            mac_name: None,
            devices: Vec::new(),
            suggested_name: String::new(),
            full: false,
        }
    }
}

fn presence(presence: Presence) -> SyncTailscale {
    match presence {
        Presence::Connected => SyncTailscale::Connected,
        Presence::SignedOut => SyncTailscale::SignedOut,
        Presence::Off => SyncTailscale::Off,
        Presence::Missing => SyncTailscale::Missing,
    }
}

/// The Settings view of the sidecar and of Tailscale.
fn view(enabled: bool, devices: &[Device], tailscale: &tailnet::Status) -> SyncStatus {
    let names = devices.iter().map(|device| device.name.as_str());
    let connected = tailscale.presence == Presence::Connected;
    SyncStatus {
        available: true,
        enabled,
        tailscale: presence(tailscale.presence),
        mac_name: connected
            .then(|| {
                tailscale.host.clone().or_else(|| {
                    let first_v4 = tailscale.ips.iter().find(|ip| ip.is_ipv4());
                    first_v4.or(tailscale.ips.first()).map(ToString::to_string)
                })
            })
            .flatten(),
        devices: devices
            .iter()
            .filter(|device| device.linked)
            .map(|device| SyncDevice {
                id: device.id.clone(),
                name: device.name.clone(),
                last_seen: device.last_seen,
            })
            .collect(),
        suggested_name: zephium_sync::link::suggest_name(names),
        full: devices.len() >= zephium_sync::sidecar::MAX_DEVICES,
    }
}

fn status_now() -> SyncStatus {
    let Some(sidecar) = sidecar() else {
        return SyncStatus::unavailable();
    };
    let _ = sidecar.purge_expired_links(zephium_sync::auth::now_unix());
    let (Ok(enabled), Ok(devices)) = (sidecar.enabled(), sidecar.devices()) else {
        return SyncStatus::unavailable();
    };
    view(enabled, &devices, &tailnet::status())
}

/// Reads sync's state and Tailscale's. Asking Tailscale can take a moment.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_status(caller: WebviewWindow) -> SyncStatus {
    if !authorize(&caller, CallerPolicy::Main, "sync_status") {
        return SyncStatus::unavailable();
    }
    tauri::async_runtime::spawn_blocking(status_now)
        .await
        .unwrap_or_else(|_| SyncStatus::unavailable())
}

/// Turns sync on or off, then reports what the sidecar holds.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_set_enabled(caller: WebviewWindow, enabled: bool) -> SyncStatus {
    if !authorize(&caller, CallerPolicy::Main, "sync_set_enabled") {
        return SyncStatus::unavailable();
    }
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(sidecar) = sidecar() {
            let _ = sidecar.set_enabled(enabled);
            rescan();
        }
        status_now()
    })
    .await
    .unwrap_or_else(|_| SyncStatus::unavailable())
}

/// A code made for one device, shown until it links or the dialog closes.
#[derive(Clone, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncLinkCode {
    pub(crate) device_id: String,
    pub(crate) name: String,
    /// The pairing link. It carries the device secret: hold it in the dialog
    /// only, never log or keep it.
    pub(crate) link: String,
    /// Modules on each side of the QR code, without its quiet zone.
    pub(crate) qr_size: u32,
    /// SVG path data of the dark modules.
    pub(crate) qr_path: String,
    /// When the code stops working unused, in Unix seconds.
    #[specta(type = f64)]
    pub(crate) expires_at: i64,
}

impl std::fmt::Debug for SyncLinkCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncLinkCode")
            .field("device_id", &self.device_id)
            .field("name", &self.name)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyncLinkRefusal {
    /// The name is empty, too long or has control characters.
    Name,
    /// Another device has the name.
    Taken,
    /// Every device slot is taken.
    Full,
    /// This Mac has no tailnet address.
    Offline,
    /// Sync is off.
    SyncOff,
    /// This build serves no sync.
    Unavailable,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum SyncLinkStart {
    Code { code: SyncLinkCode },
    Refused { reason: SyncLinkRefusal },
}

fn refusal(error: &CreateError) -> SyncLinkRefusal {
    match error {
        CreateError::Name => SyncLinkRefusal::Name,
        CreateError::Taken => SyncLinkRefusal::Taken,
        CreateError::Full => SyncLinkRefusal::Full,
        CreateError::NoAddress | CreateError::Link(_) => SyncLinkRefusal::Offline,
        CreateError::Sidecar(_) => SyncLinkRefusal::Failed,
    }
}

fn start_link(name: &str) -> SyncLinkStart {
    let refused = |reason| SyncLinkStart::Refused { reason };
    let Some(sidecar) = sidecar() else {
        return refused(SyncLinkRefusal::Unavailable);
    };
    match sidecar.enabled() {
        Ok(true) => {}
        Ok(false) => return refused(SyncLinkRefusal::SyncOff),
        Err(_) => return refused(SyncLinkRefusal::Failed),
    }
    let tailscale = tailnet::status();
    if tailscale.presence != Presence::Connected {
        return refused(SyncLinkRefusal::Offline);
    }
    let now = zephium_sync::auth::now_unix();
    let made = zephium_sync::link::create(
        &sidecar,
        name,
        tailscale.host,
        tailscale.ips,
        zephium_sync::DEFAULT_PORT,
        now,
    );
    let code = match made {
        Ok(code) => code,
        Err(error) => return refused(refusal(&error)),
    };
    let Ok(qr) = zephium_sync::qr::encode(&code.link) else {
        let _ = sidecar.cancel_link(&code.device_id);
        return refused(SyncLinkRefusal::Failed);
    };
    // The first device makes the hub listen; it should not wait a scan.
    rescan();
    SyncLinkStart::Code {
        code: SyncLinkCode {
            device_id: code.device_id,
            name: code.name,
            link: code.link.as_str().to_owned(),
            qr_size: qr.size,
            qr_path: qr.path,
            expires_at: code.expires_at,
        },
    }
}

/// Makes a code for a new device called `name`.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_link_start(caller: WebviewWindow, name: String) -> SyncLinkStart {
    if !authorize(&caller, CallerPolicy::Main, "sync_link_start") {
        return SyncLinkStart::Refused {
            reason: SyncLinkRefusal::Unavailable,
        };
    }
    tauri::async_runtime::spawn_blocking(move || start_link(&name))
        .await
        .unwrap_or(SyncLinkStart::Refused {
            reason: SyncLinkRefusal::Failed,
        })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyncLinkState {
    /// No signed request from the device yet.
    Waiting,
    /// The device signed its first request.
    Linked,
    /// Unused for ten minutes; the code is gone.
    Expired,
    /// Cancelled, removed or unknown.
    Gone,
}

fn link_state(device_id: &str) -> SyncLinkState {
    let Some(sidecar) = sidecar() else {
        return SyncLinkState::Gone;
    };
    match sidecar.link_state(device_id, zephium_sync::auth::now_unix()) {
        Ok(LinkState::Waiting { .. }) => SyncLinkState::Waiting,
        Ok(LinkState::Linked) => SyncLinkState::Linked,
        Ok(LinkState::Expired) => SyncLinkState::Expired,
        Ok(LinkState::Gone) | Err(_) => SyncLinkState::Gone,
    }
}

/// Where the code for `device_id` stands; the dialog asks while it shows.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_link_state(caller: WebviewWindow, device_id: String) -> SyncLinkState {
    if !authorize(&caller, CallerPolicy::Main, "sync_link_state") {
        return SyncLinkState::Gone;
    }
    tauri::async_runtime::spawn_blocking(move || link_state(&device_id))
        .await
        .unwrap_or(SyncLinkState::Gone)
}

/// Withdraws a code its device has not used; a device that linked stays.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_link_cancel(caller: WebviewWindow, device_id: String) -> bool {
    if !authorize(&caller, CallerPolicy::Main, "sync_link_cancel") {
        return false;
    }
    tauri::async_runtime::spawn_blocking(move || {
        let cancelled =
            sidecar().is_some_and(|sidecar| sidecar.cancel_link(&device_id).unwrap_or(false));
        rescan();
        cancelled
    })
    .await
    .unwrap_or(false)
}

/// Unlinks a device: it can no longer sync until linked again.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_device_remove(caller: WebviewWindow, device_id: String) -> bool {
    if !authorize(&caller, CallerPolicy::Main, "sync_device_remove") {
        return false;
    }
    tauri::async_runtime::spawn_blocking(move || {
        let Some(sidecar) = sidecar() else {
            return false;
        };
        let known = sidecar
            .devices()
            .is_ok_and(|devices| devices.iter().any(|device| device.id == device_id));
        let removed = known && sidecar.revoke(&device_id).unwrap_or(0) > 0;
        rescan();
        removed
    })
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, linked: bool, last_seen: Option<i64>) -> Device {
        Device {
            id: format!("id-{name}"),
            name: name.to_owned(),
            created_at: 1,
            last_seen,
            history_cursor: 0,
            linked,
        }
    }

    fn tailscale(presence: Presence, host: Option<&str>, ips: &[&str]) -> tailnet::Status {
        tailnet::Status {
            presence,
            host: host.map(str::to_owned),
            ips: ips.iter().map(|ip| ip.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn settings_list_linked_devices_and_suggest_a_free_name() {
        let devices = [
            device("iPhone", true, Some(50)),
            device("iPad", false, None),
        ];
        let status = view(
            true,
            &devices,
            &tailscale(
                Presence::Connected,
                Some("mac.tail.ts.net"),
                &["100.64.0.1"],
            ),
        );
        assert!(status.available && status.enabled && !status.full);
        assert_eq!(status.tailscale, SyncTailscale::Connected);
        assert_eq!(status.mac_name.as_deref(), Some("mac.tail.ts.net"));
        assert_eq!(
            status.devices,
            [SyncDevice {
                id: "id-iPhone".into(),
                name: "iPhone".into(),
                last_seen: Some(50),
            }],
            "a code still waiting is not a linked device"
        );
        assert_eq!(
            status.suggested_name, "iPhone 2",
            "a waiting name is taken too"
        );
    }

    #[test]
    fn the_mac_is_named_by_an_address_only_while_connected() {
        let by_address = view(
            true,
            &[],
            &tailscale(
                Presence::Connected,
                None,
                &["fd7a:115c:a1e0::1", "100.64.0.9"],
            ),
        );
        assert_eq!(by_address.mac_name.as_deref(), Some("100.64.0.9"));
        for (presence, expected) in [
            (Presence::SignedOut, SyncTailscale::SignedOut),
            (Presence::Off, SyncTailscale::Off),
            (Presence::Missing, SyncTailscale::Missing),
        ] {
            let status = view(
                true,
                &[],
                &tailscale(presence, Some("mac.tail.ts.net"), &[]),
            );
            assert_eq!(status.tailscale, expected);
            assert_eq!(status.mac_name, None);
        }
        let full: Vec<Device> = (0..zephium_sync::sidecar::MAX_DEVICES)
            .map(|n| device(&format!("phone {n}"), true, None))
            .collect();
        assert!(view(true, &full, &tailscale(Presence::Off, None, &[])).full);
    }

    #[test]
    fn refusals_say_what_the_person_can_fix() {
        assert_eq!(refusal(&CreateError::Name), SyncLinkRefusal::Name);
        assert_eq!(refusal(&CreateError::Taken), SyncLinkRefusal::Taken);
        assert_eq!(refusal(&CreateError::Full), SyncLinkRefusal::Full);
        assert_eq!(refusal(&CreateError::NoAddress), SyncLinkRefusal::Offline);
    }

    #[test]
    fn a_code_never_prints_its_link() {
        let code = SyncLinkCode {
            device_id: "d".into(),
            name: "iPhone".into(),
            link: "zephium-sync://pair?secret=s3cr3t".into(),
            qr_size: 21,
            qr_path: "M0 0h1v1h-1z".into(),
            expires_at: 1,
        };
        let printed = format!("{code:?}");
        assert!(!printed.contains("s3cr3t") && !printed.contains("M0 0"));
    }

    #[test]
    fn without_a_hub_every_command_says_unavailable() {
        // Tests never start the hub, so no data folder is set.
        assert_eq!(status_now(), SyncStatus::unavailable());
        assert_eq!(
            start_link("iPhone"),
            SyncLinkStart::Refused {
                reason: SyncLinkRefusal::Unavailable
            }
        );
        assert_eq!(link_state("id"), SyncLinkState::Gone);
    }
}
