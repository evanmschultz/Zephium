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
use host::{restore, shared_profile, undo, undo_offer};

/// No hub runs here, so no space is shared.
#[cfg(not(target_os = "macos"))]
fn shared_profile() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
fn undo_offer() -> Option<SyncUndo> {
    None
}

#[cfg(not(target_os = "macos"))]
fn undo(_key: &str) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
fn restore(_entry: i64) -> bool {
    false
}

/// What a change made here that spread to the linked devices did.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyncUndoKind {
    /// Essentials became open tabs: still open here, gone from the devices.
    Essentials,
    /// Kept tabs became open tabs.
    Pinned,
    /// Kept tabs closed for good, kept for 30 days.
    Removed,
}

/// A change made here that removed something on the linked devices, which
/// the sidebar offers to undo for a few seconds.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncUndo {
    /// New for each offer; undo names it.
    pub(crate) key: String,
    pub(crate) kind: SyncUndoKind,
    /// The page's title, the first one's when there are more.
    pub(crate) title: String,
    pub(crate) count: u32,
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
    /// A change made here that the sidebar offers to undo now.
    pub(crate) undo: Option<SyncUndo>,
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
        undo: None,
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
        undo: undo_offer(),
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

/// Undoes the change the sidebar offers as `key`: Essentials and kept tabs
/// go back in place, and what was closed for good comes back. False when
/// the offer is over.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_undo(caller: WebviewWindow, key: String) -> bool {
    if !authorize(&caller, CallerPolicy::Main, "sync_undo") || key.len() > 64 {
        return false;
    }
    tauri::async_runtime::spawn_blocking(move || undo(&key))
        .await
        .unwrap_or(false)
}

/// What a record of a synced delete held.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyncRemovedKind {
    Space,
    Page,
}

/// One record of a synced delete, for Settings › Sync.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SyncRemoved {
    /// The record's number, as text; restore names it.
    pub(crate) id: String,
    pub(crate) kind: SyncRemovedKind,
    /// The space's name, or the page's title (its address when it has none).
    pub(crate) name: String,
    /// The space a page was in.
    pub(crate) space_name: Option<String>,
    /// The pages a space held, its open tabs too; 1 for a page.
    pub(crate) pages: u32,
    /// The device the delete was made on.
    pub(crate) by: String,
    /// When, in Unix seconds.
    #[specta(type = f64)]
    pub(crate) removed_at: i64,
}

fn removed_of(entry: zephium_sync::library::TrashEntry) -> SyncRemoved {
    use zephium_sync::library::Removed;
    let (kind, name, space_name, pages) = match entry.removed {
        Removed::Space { space, open } => {
            let pages = space.essentials.len() + space.pinned.len() + open.len();
            (SyncRemovedKind::Space, space.name, None, pages)
        }
        Removed::Item {
            space_name, item, ..
        } => {
            let name = if item.title.trim().is_empty() {
                item.url
            } else {
                item.title
            };
            (SyncRemovedKind::Page, name, Some(space_name), 1)
        }
    };
    SyncRemoved {
        id: entry.id.to_string(),
        kind,
        name,
        space_name: space_name.filter(|name| !name.is_empty()),
        pages: u32::try_from(pages).unwrap_or(u32::MAX),
        by: entry.by,
        removed_at: entry.removed_at,
    }
}

fn removed_now() -> Vec<SyncRemoved> {
    sync_settings::sidecar()
        .and_then(|sidecar| sidecar.trash(zephium_sync::auth::now_unix()).ok())
        .unwrap_or_default()
        .into_iter()
        .map(removed_of)
        .collect()
}

/// What synced deletes removed in the last 30 days, newest first, from any
/// device or this Mac.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_removed(caller: WebviewWindow) -> Vec<SyncRemoved> {
    if !authorize(&caller, CallerPolicy::Main, "sync_removed") {
        return Vec::new();
    }
    tauri::async_runtime::spawn_blocking(removed_now)
        .await
        .unwrap_or_default()
}

/// Puts back what record `id` of a synced delete holds, on every device.
/// False when the record is gone or the browser could not.
#[tauri::command]
#[specta::specta]
pub(crate) async fn sync_restore(caller: WebviewWindow, id: String) -> bool {
    if !authorize(&caller, CallerPolicy::Main, "sync_restore") {
        return false;
    }
    let Some(entry) = id.parse::<i64>().ok().filter(|entry| *entry > 0) else {
        return false;
    };
    tauri::async_runtime::spawn_blocking(move || restore(entry))
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zephium_sync::library::{LibItem, LibSpace, Removed, Section, TrashEntry};

    fn item(url: &str, title: &str) -> LibItem {
        LibItem {
            id: "01J00000000000000000000011".into(),
            url: url.into(),
            title: title.into(),
            folder: None,
        }
    }

    #[test]
    fn records_read_as_settings_lists_them() {
        let page = removed_of(TrashEntry {
            id: 7,
            removed_at: 100,
            by: "iPhone".into(),
            removed: Removed::Item {
                space: "s".into(),
                space_name: "Work".into(),
                section: Section::Pinned,
                item: item("https://wiki.example/", " "),
            },
        });
        assert_eq!(
            page,
            SyncRemoved {
                id: "7".into(),
                kind: SyncRemovedKind::Page,
                name: "https://wiki.example/".into(),
                space_name: Some("Work".into()),
                pages: 1,
                by: "iPhone".into(),
                removed_at: 100,
            }
        );
        let space = removed_of(TrashEntry {
            id: 8,
            removed_at: 200,
            by: "Studio".into(),
            removed: Removed::Space {
                space: LibSpace {
                    id: "s".into(),
                    name: "Play".into(),
                    look: Default::default(),
                    essentials: vec![item("https://a.example/", "A")],
                    pinned: vec![item("https://b.example/", "B")],
                },
                open: vec![item("https://c.example/", "C")],
            },
        });
        assert_eq!(
            (
                space.kind,
                space.name.as_str(),
                space.pages,
                space.space_name
            ),
            (SyncRemovedKind::Space, "Play", 3, None)
        );
    }
}
