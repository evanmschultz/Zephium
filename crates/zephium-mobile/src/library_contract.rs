//! Values for the library (spaces, Essentials, kept tabs, other devices'
//! open tabs) that cross the chrome IPC boundary. Every field is camelCase
//! on the wire. Kept apart from [`crate::contract`] so the tab chrome and the
//! library can change on their own.
//!
//! The chrome sends one [`LibraryCommand`] through the `library` command
//! and reads a [`LibraryReply`]; it renders the whole [`LibraryState`] that
//! [`LIBRARY_EVENT`] carries after every change.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zephium_core::spaces::SpaceLook;
use zephium_sync::library::Section;

/// Event that carries the whole [`LibraryState`] after every change.
pub const LIBRARY_EVENT: &str = "mobile://library";

/// The one command the chrome calls with a [`LibraryCommand`].
pub const LIBRARY_COMMAND: &str = "library";

/// Days a synced delete stays restorable, as the Mac keeps its record.
pub const RESTORE_DAYS: u32 = 30;

/// Where an Essential or kept tab sits, as the chrome names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shelf {
    Essentials,
    Pinned,
}

impl Shelf {
    pub fn section(self) -> Section {
        match self {
            Self::Essentials => Section::Essentials,
            Self::Pinned => Section::Pinned,
        }
    }

    pub fn of(section: Section) -> Option<Self> {
        match section {
            Section::Essentials => Some(Self::Essentials),
            Section::Pinned => Some(Self::Pinned),
            Section::Open => None,
        }
    }
}

/// Everything the chrome draws for spaces and devices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryState {
    /// The shared spaces in order, with this device's edits not yet
    /// confirmed by the Mac already applied.
    pub spaces: Vec<SpaceView>,
    /// The space this device shows; None while there is no space at all
    /// (before the first exchange with a Mac).
    pub current_space_id: Option<String>,
    /// This device's tabs by id, each with the space it shows in. A tab
    /// missing here shows in the current space.
    pub tab_spaces: BTreeMap<String, String>,
    /// Tabs opened from an Essential or kept tab: tab id to item id. The
    /// chrome draws such a tab as its item, not in the open-tab list.
    pub tab_items: BTreeMap<String, String>,
    /// Every other linked device, the Mac first, with its open tabs.
    pub devices: Vec<DeviceTabs>,
    /// The careful mode, a setting every device shares.
    pub careful_deletes: bool,
    /// What synced deletes removed, newest first; restorable for
    /// [`RESTORE_DAYS`].
    pub trash: Vec<TrashView>,
    pub sync: LibrarySyncView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceView {
    pub id: String,
    pub name: String,
    /// Icon, colour and theme, in the Mac's own shape.
    pub look: SpaceLook,
    pub essentials: Vec<ItemView>,
    pub pinned: Vec<ItemView>,
    /// This device's open tabs in the space.
    pub tab_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    pub id: String,
    pub url: String,
    pub title: String,
    /// The Mac folder it is kept in; shown only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Made here and not yet confirmed by the Mac.
    pub pending: bool,
}

/// Another device and what is open on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceTabs {
    pub id: String,
    pub name: String,
    /// "Mac", "iPhone" or "iPad".
    pub kind: String,
    /// When the Mac last heard from it, Unix seconds; the Mac's own list is
    /// as old as [`LibrarySyncView::last_exchange_at`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<i64>,
    pub tabs: Vec<RemoteTab>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTab {
    pub url: String,
    pub title: String,
    /// The shared space the tab is in on that device, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The tab in front on that device.
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrashKind {
    Space,
    Item,
}

/// One record of a synced delete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashView {
    pub id: i64,
    /// Unix seconds.
    pub removed_at: i64,
    /// The device the delete came from.
    pub by: String,
    pub kind: TrashKind,
    /// The space's name, or the item's title (its address when untitled).
    pub name: String,
    /// The item's address; None for a space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The space an item was in; the space itself for a space.
    pub space_name: String,
    /// Pages the record puts back.
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySyncView {
    /// Edits made here that the Mac has not answered yet.
    pub pending_edits: usize,
    /// False when the paired Mac is from before shared spaces; None before
    /// the first exchange.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_supported: Option<bool>,
    /// Unix seconds of the last exchange with the Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exchange_at: Option<i64>,
    /// Why the library could not be saved on this device, when it could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_error: Option<String>,
    /// Why the last exchange with the Mac did not go through, in plain
    /// words; None after one that did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// What the chrome asks of the library. Ids are the ones [`LibraryState`]
/// lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LibraryCommand {
    /// Answers [`LibraryReply::State`].
    State,
    SelectSpace {
        id: String,
    },
    /// Answers [`LibraryReply::Created`] with the new space's id.
    CreateSpace {
        name: String,
        #[serde(default)]
        look: SpaceLook,
    },
    RenameSpace {
        id: String,
        name: String,
    },
    SetSpaceLook {
        id: String,
        look: SpaceLook,
    },
    /// Moves a space before `before`, or last.
    ReorderSpace {
        id: String,
        #[serde(default)]
        before: Option<String>,
    },
    /// Answers [`LibraryReply::Warning`]: what deleting would do. Ask it
    /// first and confirm when [`DeleteWarning::spreads`].
    CheckDeleteSpace {
        id: String,
    },
    DeleteSpace {
        id: String,
    },
    /// Keeps a page as an Essential or kept tab, in `spaceId` or the
    /// current space. With `tabId`, that open tab becomes the item's tab.
    /// Answers [`LibraryReply::Created`] with the item's id.
    AddItem {
        url: String,
        title: String,
        shelf: Shelf,
        #[serde(default)]
        space_id: Option<String>,
        #[serde(default)]
        before: Option<String>,
        #[serde(default)]
        tab_id: Option<String>,
    },
    MoveItem {
        id: String,
        space_id: String,
        shelf: Shelf,
        #[serde(default)]
        before: Option<String>,
    },
    /// Takes an item off its shelf and keeps it open as a tab, here and on
    /// the Mac. Spreads no delete, so it needs no warning.
    UnkeepItem {
        id: String,
    },
    /// Answers [`LibraryReply::Warning`] for removing an item.
    CheckRemoveItem {
        id: String,
    },
    RemoveItem {
        id: String,
    },
    /// Opens an Essential or kept tab: its tab when one is open, else a new
    /// one.
    OpenItem {
        id: String,
    },
    /// Moves one of this device's tabs to another space.
    MoveTab {
        tab_id: String,
        space_id: String,
    },
    /// Opens another device's tab here, in the current space.
    OpenRemoteTab {
        url: String,
        title: String,
    },
    SetCarefulDeletes {
        careful: bool,
    },
    RestoreTrash {
        entry: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LibraryReply {
    Done,
    /// The edit changed nothing (already so).
    Unchanged,
    Created {
        id: String,
    },
    Warning {
        warning: DeleteWarning,
    },
    State {
        state: LibraryState,
    },
}

/// What a delete would do, for the confirm the chrome shows first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteWarning {
    pub target: DeleteTarget,
    /// The delete would be refused; say why instead of asking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<DeleteRefusal>,
    /// The delete removes it on every linked device: confirm first and say
    /// so ("Removed on all your linked devices").
    pub spreads: bool,
    pub careful_deletes: bool,
    /// The linked devices it reaches, by name, the Mac first. Empty before
    /// the first exchange; it still reaches the Mac then.
    pub devices: Vec<String>,
    /// Essentials and kept tabs a space holds.
    pub items: usize,
    /// This device's open tabs in a space; they close with it.
    pub tabs_here: usize,
    /// Days the Mac keeps what a synced delete removed.
    pub restore_days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DeleteTarget {
    Space {
        id: String,
        name: String,
    },
    Item {
        id: String,
        title: String,
        url: String,
        shelf: Shelf,
        space_id: String,
        space_name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeleteRefusal {
    /// Every device keeps at least one space.
    LastSpace,
    /// The careful mode deletes only an empty space.
    NotEmpty,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_read_the_chrome_shape() {
        let cases: [(&str, LibraryCommand); 4] = [
            (r#"{"kind":"state"}"#, LibraryCommand::State),
            (
                r#"{"kind":"addItem","url":"https://a.test/","title":"A","shelf":"essentials","tabId":"t3"}"#,
                LibraryCommand::AddItem {
                    url: "https://a.test/".into(),
                    title: "A".into(),
                    shelf: Shelf::Essentials,
                    space_id: None,
                    before: None,
                    tab_id: Some("t3".into()),
                },
            ),
            (
                r#"{"kind":"moveTab","tabId":"t1","spaceId":"s1"}"#,
                LibraryCommand::MoveTab {
                    tab_id: "t1".into(),
                    space_id: "s1".into(),
                },
            ),
            (
                r#"{"kind":"createSpace","name":"Work"}"#,
                LibraryCommand::CreateSpace {
                    name: "Work".into(),
                    look: SpaceLook::default(),
                },
            ),
        ];
        for (json, expected) in cases {
            let parsed: LibraryCommand = serde_json::from_str(json).unwrap();
            assert_eq!(parsed, expected, "{json}");
        }
        assert!(serde_json::from_str::<LibraryCommand>(r#"{"kind":"dropTables"}"#).is_err());
    }

    #[test]
    fn replies_and_state_use_camel_case() {
        let warning = DeleteWarning {
            target: DeleteTarget::Item {
                id: "i1".into(),
                title: "A".into(),
                url: "https://a.test/".into(),
                shelf: Shelf::Pinned,
                space_id: "s1".into(),
                space_name: "Work".into(),
            },
            refusal: None,
            spreads: true,
            careful_deletes: false,
            devices: vec!["Mac".into()],
            items: 0,
            tabs_here: 0,
            restore_days: RESTORE_DAYS,
        };
        let value = serde_json::to_value(LibraryReply::Warning { warning }).unwrap();
        assert_eq!(value["kind"], "warning");
        assert_eq!(value["warning"]["target"]["kind"], "item");
        assert_eq!(value["warning"]["target"]["spaceName"], "Work");
        assert_eq!(value["warning"]["restoreDays"], 30);
        let state = serde_json::to_value(LibraryState::default()).unwrap();
        assert!(state.get("currentSpaceId").is_some());
        assert_eq!(state["sync"]["pendingEdits"], 0);
        assert_eq!(state["carefulDeletes"], false);
    }
}
