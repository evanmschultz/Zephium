//! The browser's side of the spaces linked devices share: the sync hub's
//! host on macOS (`host`), and what the sidebar and the space editor read of
//! the other devices. Rust tells the main window when another device's open
//! tabs or the shared spaces changed, by `zephium:sync-devices-changed`.

use super::*;

#[cfg(target_os = "macos")]
mod host;
#[cfg(target_os = "macos")]
pub(crate) use host::ShellLibrary;
#[cfg(target_os = "macos")]
use host::{removal_record, shared_profile};

/// No hub runs here, so no space is shared.
#[cfg(not(target_os = "macos"))]
fn shared_profile() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
fn removal_record(_space: &str) -> Option<(String, zephium_sync::library::Removed)> {
    None
}

/// One open tab of another device.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncDeviceTab {
    pub(crate) url: String,
    pub(crate) title: String,
    /// The shared space it is open in on that device, when it says.
    pub(crate) space: Option<String>,
    /// In front on that device.
    pub(crate) active: bool,
}

/// Another linked device with the tabs it has open.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncDeviceTabs {
    pub(crate) id: String,
    pub(crate) name: String,
    /// "iPhone", "iPad", or what the device calls itself.
    pub(crate) kind: String,
    /// When it last synced, in Unix seconds.
    #[specta(type = Option<f64>)]
    pub(crate) last_seen: Option<i64>,
    pub(crate) tabs: Vec<SyncDeviceTab>,
}

/// The linked devices for the sidebar, empty where no device is linked or
/// this build serves no sync.
#[derive(Clone, Debug, Default, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncDevicesView {
    pub(crate) devices: Vec<SyncDeviceTabs>,
    /// The owner's careful mode for deletes (see Settings › Sync).
    pub(crate) careful: bool,
    /// The profile linked devices share, when the browser is up.
    pub(crate) profile: Option<String>,
}

fn devices_of(sidecar: &zephium_sync::sidecar::Sidecar) -> SyncDevicesView {
    let Ok(mac) = sidecar.mac_id() else {
        return SyncDevicesView::default();
    };
    let devices = sidecar
        .linked_presence(&mac)
        .unwrap_or_default()
        .into_iter()
        .map(|device| SyncDeviceTabs {
            id: device.id,
            name: device.name,
            kind: device.kind,
            last_seen: device.last_seen,
            tabs: device
                .tabs
                .into_iter()
                .map(|tab| SyncDeviceTab {
                    url: tab.url,
                    title: tab.title,
                    space: tab.space,
                    active: tab.active,
                })
                .collect(),
        })
        .collect();
    SyncDevicesView {
        devices,
        careful: sidecar.careful_deletes().unwrap_or(false),
        profile: None,
    }
}

fn devices_now() -> SyncDevicesView {
    let Some(sidecar) = sync_settings::sidecar() else {
        return SyncDevicesView::default();
    };
    let view = devices_of(&sidecar);
    if view.devices.is_empty() {
        return view;
    }
    SyncDevicesView {
        profile: shared_profile(),
        ..view
    }
}

/// The other linked devices and the tabs each has open.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_devices(caller: WebviewWindow) -> SyncDevicesView {
    if !authorize(&caller, CallerPolicy::Main, "sync_devices") {
        return SyncDevicesView::default();
    }
    tauri::async_runtime::spawn_blocking(devices_now)
        .await
        .unwrap_or_default()
}

fn note_space_delete(space: &str) -> bool {
    let Some(sidecar) = sync_settings::sidecar() else {
        return false;
    };
    let linked = sidecar
        .devices()
        .is_ok_and(|devices| devices.iter().any(zephium_sync::sidecar::Device::linked));
    if !linked {
        return false;
    }
    let Some((by, removed)) = removal_record(space) else {
        return false;
    };
    sidecar
        .add_trash(&by, &removed, zephium_sync::auth::now_unix())
        .is_ok()
}

/// Keeps what deleting `space_id` here will remove, restorable from any
/// linked device for 30 days. The frame calls it after the owner confirmed
/// and before the delete; false when nothing was kept (no device linked).
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_note_space_delete(caller: WebviewWindow, space_id: String) -> bool {
    if !authorize(&caller, CallerPolicy::Main, "sync_note_space_delete")
        || space_id.len() > zephium_sync::wire::MAX_ID_CHARS
    {
        return false;
    }
    tauri::async_runtime::spawn_blocking(move || note_space_delete(&space_id))
        .await
        .unwrap_or(false)
}
