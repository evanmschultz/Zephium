//! Settings › Sync: how Tailscale stands on this Mac, the sync switch, the
//! linked iPhones and iPads, and linking a new one by a QR code that the
//! owner then approves here, after checking both screens show one code. The
//! rules (names, the ten-minute code and request, the code) live in
//! `zephium-sync`; these commands read them for the frame.
//!
//! A link carries a device secret. It goes to the dialog that shows it and
//! nowhere else: nothing here logs it.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use zephium_sync::link::CreateError;
use zephium_sync::sidecar::{ApproveOutcome, Asking, Device, LinkState, Pairing, Sidecar};
use zephium_sync::tailnet::{self, Presence};

/// The data folder whose `sync.sqlite` the hub serves; unset where this
/// build runs no hub, so every command answers that sync is unavailable.
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Starts the sync hub for `data_dir` and serves its Settings. Linked
/// devices share the browser's spaces through `app`'s shell.
#[cfg(target_os = "macos")]
pub(crate) fn start(app: tauri::AppHandle, store: zephium_sync::SharedStore, data_dir: &Path) {
    let _ = DATA_DIR.set(data_dir.to_path_buf());
    let library = sync_library::ShellLibrary::install(app);
    zephium_sync::server::start_with_library(store, data_dir, Some(library));
}

pub(crate) fn sidecar() -> Option<Sidecar> {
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

/// A device that asks to link and waits for the owner.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncLinkRequest {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The six digits the device shows too, spaced: "472 915".
    pub(crate) code: String,
    /// What the device says it is, such as "iPad".
    pub(crate) model: Option<String>,
    /// Two devices used its code: it cannot be approved, only rejected.
    pub(crate) contested: bool,
    /// When the request stops waiting, in Unix seconds.
    #[specta(type = f64)]
    pub(crate) expires_at: i64,
}

fn request(id: &str, name: &str, asking: &Asking) -> SyncLinkRequest {
    SyncLinkRequest {
        id: id.to_owned(),
        name: name.to_owned(),
        code: zephium_sync::auth::spaced_code(&asking.code),
        model: asking.model.clone(),
        contested: asking.contested,
        expires_at: asking.expires_at,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncStatus {
    /// False where this build serves no sync, such as off macOS.
    pub(crate) available: bool,
    pub(crate) enabled: bool,
    pub(crate) tailscale: SyncTailscale,
    /// This Mac as devices reach it: its MagicDNS name, or an address.
    pub(crate) mac_name: Option<String>,
    /// Linked (approved) devices; a code still waiting for its device, or a
    /// device that asks to link, is not one.
    pub(crate) devices: Vec<SyncDevice>,
    /// Devices that ask to link and wait for the owner's approval.
    pub(crate) requests: Vec<SyncLinkRequest>,
    /// A name no device has, to offer for the next one.
    pub(crate) suggested_name: String,
    /// Every device slot is taken.
    pub(crate) full: bool,
    /// The careful mode for deletes, shared by every device: a removal on
    /// another device becomes an unloaded open tab here, and a space goes
    /// only when it is empty. Off by default: deletes sync.
    pub(crate) careful_deletes: bool,
}

impl SyncStatus {
    fn unavailable() -> Self {
        Self {
            available: false,
            enabled: false,
            tailscale: SyncTailscale::Missing,
            mac_name: None,
            devices: Vec::new(),
            requests: Vec::new(),
            suggested_name: String::new(),
            full: false,
            careful_deletes: false,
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
            .filter(|device| device.linked())
            .map(|device| SyncDevice {
                id: device.id.clone(),
                name: device.name.clone(),
                last_seen: device.last_seen,
            })
            .collect(),
        requests: devices
            .iter()
            .filter_map(|device| match &device.pairing {
                Pairing::Asking(asking) => Some(request(&device.id, &device.name, asking)),
                Pairing::Waiting { .. } | Pairing::Linked => None,
            })
            .collect(),
        suggested_name: zephium_sync::link::suggest_name(names),
        full: devices.len() >= zephium_sync::sidecar::MAX_DEVICES,
        careful_deletes: false,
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
    SyncStatus {
        careful_deletes: sidecar.careful_deletes().unwrap_or(false),
        ..view(enabled, &devices, &tailnet::status())
    }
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

/// Turns the careful mode for deletes on or off for every linked device,
/// then reports what the sidecar holds. Devices take it at their next sync.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_set_careful_deletes(caller: WebviewWindow, careful: bool) -> SyncStatus {
    if !authorize(&caller, CallerPolicy::Main, "sync_set_careful_deletes") {
        return SyncStatus::unavailable();
    }
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(sidecar) = sidecar() {
            let _ = sidecar.set_careful_deletes(careful);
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

#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum SyncLinkState {
    /// No device has asked with the code yet.
    Waiting,
    /// A device asked to link; the owner approves or rejects it.
    Asking { request: SyncLinkRequest },
    /// The owner approved the device.
    Linked,
    /// Unused or unapproved for ten minutes; the code is gone.
    Expired,
    /// Cancelled, rejected, removed or unknown.
    Gone,
}

fn link_state_of(sidecar: &Sidecar, device_id: &str) -> SyncLinkState {
    match sidecar.link_state(device_id, zephium_sync::auth::now_unix()) {
        Ok(LinkState::Waiting { .. }) => SyncLinkState::Waiting,
        Ok(LinkState::Asking(asking)) => {
            let name = sidecar
                .devices()
                .ok()
                .and_then(|devices| devices.into_iter().find(|device| device.id == device_id))
                .map(|device| device.name)
                .unwrap_or_default();
            SyncLinkState::Asking {
                request: request(device_id, &name, &asking),
            }
        }
        Ok(LinkState::Linked) => SyncLinkState::Linked,
        Ok(LinkState::Expired) => SyncLinkState::Expired,
        Ok(LinkState::Gone) | Err(_) => SyncLinkState::Gone,
    }
}

fn link_state(device_id: &str) -> SyncLinkState {
    sidecar().map_or(SyncLinkState::Gone, |sidecar| {
        link_state_of(&sidecar, device_id)
    })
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyncApproval {
    /// Linked: the device syncs from now on.
    Approved,
    /// Two devices used the code; it is not approved.
    Contested,
    /// Nothing waits for approval: not asked, expired, rejected or removed.
    Gone,
}

fn approval(outcome: ApproveOutcome) -> SyncApproval {
    match outcome {
        ApproveOutcome::Approved => SyncApproval::Approved,
        ApproveOutcome::Contested => SyncApproval::Contested,
        ApproveOutcome::NotAsking => SyncApproval::Gone,
    }
}

fn approve(device_id: &str) -> SyncApproval {
    let Some(sidecar) = sidecar() else {
        return SyncApproval::Gone;
    };
    let outcome = sidecar
        .approve(device_id, zephium_sync::auth::now_unix())
        .map_or(SyncApproval::Gone, approval);
    rescan();
    outcome
}

/// Approves a device that asks to link, once the owner saw it shows the
/// same code.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_link_approve(caller: WebviewWindow, device_id: String) -> SyncApproval {
    if !authorize(&caller, CallerPolicy::Main, "sync_link_approve") {
        return SyncApproval::Gone;
    }
    tauri::async_runtime::spawn_blocking(move || approve(&device_id))
        .await
        .unwrap_or(SyncApproval::Gone)
}

/// Withdraws a code its device has not used, or rejects a device that asks
/// to link; a device that is linked stays.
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
        let pairing = if linked {
            Pairing::Linked
        } else {
            Pairing::Waiting { expires_at: 600 }
        };
        with_pairing(name, pairing, last_seen)
    }

    fn with_pairing(name: &str, pairing: Pairing, last_seen: Option<i64>) -> Device {
        Device {
            id: format!("id-{name}"),
            name: name.to_owned(),
            created_at: 1,
            last_seen,
            history_cursor: 0,
            pairing,
        }
    }

    #[test]
    fn a_device_that_asks_is_a_request_never_a_linked_device() {
        let asking = Asking {
            code: "472915".into(),
            expires_at: 900,
            contested: false,
            model: Some("iPad".into()),
        };
        let devices = [
            device("iPhone", true, None),
            device("Scanning", false, None),
            with_pairing("iPad", Pairing::Asking(asking.clone()), None),
            with_pairing(
                "Seen twice",
                Pairing::Asking(Asking {
                    contested: true,
                    ..asking
                }),
                None,
            ),
        ];
        let status = view(
            true,
            &devices,
            &tailscale(Presence::Connected, None, &["100.64.0.1"]),
        );
        assert_eq!(
            status
                .devices
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["iPhone"],
            "only an approved device reads as linked"
        );
        assert_eq!(
            status.requests,
            [
                SyncLinkRequest {
                    id: "id-iPad".into(),
                    name: "iPad".into(),
                    code: "472 915".into(),
                    model: Some("iPad".into()),
                    contested: false,
                    expires_at: 900,
                },
                SyncLinkRequest {
                    id: "id-Seen twice".into(),
                    name: "Seen twice".into(),
                    code: "472 915".into(),
                    model: Some("iPad".into()),
                    contested: true,
                    expires_at: 900,
                }
            ]
        );
        assert_eq!(status.suggested_name, "iPhone 2");
    }

    #[test]
    fn approvals_say_what_happened() {
        assert_eq!(approval(ApproveOutcome::Approved), SyncApproval::Approved);
        assert_eq!(approval(ApproveOutcome::Contested), SyncApproval::Contested);
        assert_eq!(approval(ApproveOutcome::NotAsking), SyncApproval::Gone);
        assert_eq!(approve("id"), SyncApproval::Gone, "no hub in tests");
    }

    #[test]
    fn the_dialog_reads_every_state_of_a_code() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = Sidecar::open(dir.path()).unwrap();
        let now = zephium_sync::auth::now_unix();
        let made = sidecar.add_pending_device("iPhone", now).unwrap();
        assert_eq!(link_state_of(&sidecar, &made.id), SyncLinkState::Waiting);
        let share = zephium_sync::auth::b64(&[1u8; zephium_sync::auth::SHARE_BYTES]);
        let zephium_sync::sidecar::AskOutcome::Asked { value, expires_at } = sidecar
            .ask_to_link(&made.id, &share, Some("iPhone"), now)
            .unwrap()
        else {
            panic!("not asked");
        };
        let code = zephium_sync::auth::pairing_code(&made.secret, &made.id, &share, &value);
        assert_eq!(
            link_state_of(&sidecar, &made.id),
            SyncLinkState::Asking {
                request: SyncLinkRequest {
                    id: made.id.clone(),
                    name: "iPhone".into(),
                    code: zephium_sync::auth::spaced_code(&code),
                    model: Some("iPhone".into()),
                    contested: false,
                    expires_at,
                }
            }
        );
        sidecar.approve(&made.id, now).unwrap();
        assert_eq!(link_state_of(&sidecar, &made.id), SyncLinkState::Linked);
        sidecar.revoke(&made.id).unwrap();
        assert_eq!(link_state_of(&sidecar, &made.id), SyncLinkState::Gone);
        let late = sidecar
            .add_pending_device("iPad", now - zephium_sync::sidecar::LINK_TTL_SECS)
            .unwrap();
        assert_eq!(link_state_of(&sidecar, &late.id), SyncLinkState::Expired);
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
