//! The library: the spaces, Essentials and kept tabs every linked device
//! shares, the edits a phone sends for them, and the phone's merge.
//!
//! The Mac decides the order of all edits. A phone keeps a full copy of the
//! Mac's document plus a queue of its own edits ([`PhoneLibrary`]). An edit
//! shows on the phone at once and is queued; after each exchange the phone
//! takes the Mac's document and applies the edits still queued again.
//!
//! Deletes sync: removing an Essential, a kept tab or a space on any device
//! removes it on every device, and the Mac keeps what a synced delete removed
//! for [`TRASH_KEEP_SECS`], restorable ([`Op::TrashRestore`]). In the careful
//! mode ([`LibrarySettings::careful_deletes`], a synced setting) a removal
//! elsewhere becomes a plain unloaded open tab, and a space is deleted only
//! when it is empty.
//!
//! [`apply`] is the rule every side follows for one edit. The phone runs it
//! on its copy; the Mac's [`LibraryHost`] keeps the same rules on its live
//! session.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use zephium_core::spaces::SpaceLook;

use crate::presence::PresenceTab;
use crate::wire::{valid_id, MAX_TITLE_BYTES, MAX_URL_BYTES};

/// Edits one message carries at most.
pub const MAX_OPS_PER_MESSAGE: usize = 256;
/// Spaces the library holds, as one profile may on the Mac.
pub const MAX_LIBRARY_SPACES: usize = zephium_core::spaces::MAX_PROFILE_SPACES;
/// Essentials and kept tabs the library holds in all.
pub const MAX_LIBRARY_ITEMS: usize = zephium_core::session::MAX_SESSION_ITEMS;
/// Edits a phone holds unsent at most.
pub const MAX_QUEUED_OPS: usize = 1024;
/// How long the Mac keeps what a synced delete removed.
pub const TRASH_KEEP_SECS: i64 = 30 * 24 * 60 * 60;
/// Records of synced deletes kept at most.
pub const MAX_TRASH_ENTRIES: usize = 256;
/// Records of synced deletes one document lists at most, newest first.
pub const MAX_TRASH_IN_DOCUMENT: usize = 64;
/// Serialized bytes the records in one document fill at most.
pub const TRASH_BYTES_BUDGET: usize = 512 * 1024;
/// Serialized bytes one library document fills at most.
pub const LIBRARY_BYTES_BUDGET: usize = 3 * 1024 * 1024;
/// Serialized bytes a document keeps for its spaces' own fields (at most
/// [`MAX_LIBRARY_SPACES`] names of [`MAX_TITLE_BYTES`] and their looks),
/// apart from their tabs.
const SPACES_BYTES_SLACK: usize = 256 * 1024;
/// Characters of a folder name.
const MAX_FOLDER_NAME_CHARS: usize = zephium_core::session::MAX_SESSION_NAME_CHARS;

/// Where in a space an item sits. [`Section::Open`] is the Mac's open tabs,
/// which are not in the library: an item moved there leaves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Essentials,
    Pinned,
    Open,
}

/// One Essential or kept tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibItem {
    pub id: String,
    pub url: String,
    pub title: String,
    /// The folder the Mac keeps it in, shown only; folders are read-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// One space with its Essentials and kept (Pinned) tabs, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibSpace {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "SpaceLook::is_default")]
    pub look: SpaceLook,
    #[serde(default)]
    pub essentials: Vec<LibItem>,
    #[serde(default)]
    pub pinned: Vec<LibItem>,
}

impl LibSpace {
    fn list(&self, section: Section) -> Option<&Vec<LibItem>> {
        match section {
            Section::Essentials => Some(&self.essentials),
            Section::Pinned => Some(&self.pinned),
            Section::Open => None,
        }
    }

    fn list_mut(&mut self, section: Section) -> Option<&mut Vec<LibItem>> {
        match section {
            Section::Essentials => Some(&mut self.essentials),
            Section::Pinned => Some(&mut self.pinned),
            Section::Open => None,
        }
    }

    fn is_empty(&self) -> bool {
        self.essentials.is_empty() && self.pinned.is_empty()
    }
}

/// Settings every device shares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySettings {
    /// Off (the default): a delete on any device removes the thing on every
    /// device. On: a removal elsewhere becomes an unloaded open tab, and a
    /// space is deleted only when it is empty.
    #[serde(default)]
    pub careful_deletes: bool,
}

/// The document every device shares: spaces in order, the shared settings,
/// and the newest records of synced deletes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    pub spaces: Vec<LibSpace>,
    #[serde(default)]
    pub settings: LibrarySettings,
    #[serde(default)]
    pub trash: Vec<TrashEntry>,
}

/// One value an edit changes: what the sender saw, and what it wants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change<T> {
    pub from: T,
    pub to: T,
}

/// One edit, as a device sends it. Ids of new things are made by the sender
/// ([`new_id`]), so the same edit sent twice adds nothing twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Op {
    /// A new space, before `before` or last.
    SpaceCreate {
        id: String,
        name: String,
        #[serde(default, skip_serializing_if = "SpaceLook::is_default")]
        look: SpaceLook,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
    /// A rename or a new look; each change applies only if the value is
    /// still what the sender saw.
    SpaceUpdate {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<Change<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        look: Option<Change<SpaceLook>>,
    },
    SpaceReorder {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
    /// Deletes the space with everything in it, on every device. In the
    /// careful mode only an empty space goes.
    SpaceDelete { id: String },
    /// A new Essential or kept tab. A space that is gone means the first
    /// space; the same address already in that list adds nothing.
    ItemAdd {
        id: String,
        space: String,
        section: Section,
        url: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        /// The folder it goes back into, named: only a restore sends one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    /// Moves an item, if it is still in the space the sender saw it in.
    ItemMove {
        id: String,
        space: String,
        section: Section,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        expect_space: String,
    },
    /// Removes an Essential or kept tab, if it still opens the address the
    /// sender saw. In the careful mode it becomes an unloaded open tab.
    ItemRemove { id: String, expect_url: String },
    /// Turns the careful mode on or off for every device.
    SetCarefulDeletes { careful: bool },
    /// Puts back what a synced delete removed.
    TrashRestore { entry: i64 },
}

/// What applying one edit did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Applied,
    /// Nothing to do: already so, or already gone.
    Unchanged,
    /// The value changed since the sender saw it; nothing was changed.
    Conflict,
    /// Not allowed now (a full library, a missing thing, a non-empty space
    /// in the careful mode); nothing was changed.
    Refused,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Unchanged => "unchanged",
            Self::Conflict => "conflict",
            Self::Refused => "refused",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Applied,
            Self::Unchanged,
            Self::Conflict,
            Self::Refused,
        ]
        .into_iter()
        .find(|outcome| outcome.as_str() == text)
    }
}

/// An edit with the id its sender gave it, so a resent edit is answered,
/// not applied again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedOp {
    pub id: String,
    pub op: Op,
}

/// The Mac's answer for one edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpResult {
    pub id: String,
    pub outcome: Outcome,
}

/// What a synced delete removed, enough to put it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Removed {
    /// A space with its Essentials, kept tabs and the Mac's open tabs in it.
    Space {
        space: LibSpace,
        #[serde(default)]
        open: Vec<LibItem>,
    },
    /// One Essential, kept tab or open tab.
    Item {
        space: String,
        space_name: String,
        section: Section,
        item: LibItem,
    },
}

impl Removed {
    /// The edits that put it back. A space that is gone again means the
    /// first space, as for any addition.
    pub fn restore_ops(&self) -> Vec<Op> {
        let add = |space: &str, section: Section, item: &LibItem| Op::ItemAdd {
            id: item.id.clone(),
            space: space.to_owned(),
            section,
            url: item.url.clone(),
            title: item.title.clone(),
            before: None,
            folder: item.folder.clone(),
        };
        match self {
            Self::Space { space, open } => {
                let mut ops = vec![Op::SpaceCreate {
                    id: space.id.clone(),
                    name: space.name.clone(),
                    look: space.look.clone(),
                    before: None,
                }];
                ops.extend(
                    space
                        .essentials
                        .iter()
                        .map(|item| add(&space.id, Section::Essentials, item)),
                );
                ops.extend(
                    space
                        .pinned
                        .iter()
                        .map(|item| add(&space.id, Section::Pinned, item)),
                );
                ops.extend(open.iter().map(|item| add(&space.id, Section::Open, item)));
                ops
            }
            Self::Item {
                space,
                section,
                item,
                ..
            } => vec![add(space, *section, item)],
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Space { space, open } => {
                valid_space(space) && open.len() <= MAX_LIBRARY_ITEMS && open.iter().all(valid_item)
            }
            Self::Item {
                space,
                space_name,
                item,
                ..
            } => valid_id(space) && space_name.len() <= MAX_TITLE_BYTES && valid_item(item),
        }
    }
}

/// A record of a synced delete, kept on the Mac.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashEntry {
    pub id: i64,
    pub removed_at: i64,
    /// The name of the device the delete came from.
    pub by: String,
    pub removed: Removed,
}

/// What [`apply`] did with one edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub outcome: Outcome,
    /// What a synced delete removed, to keep for [`TRASH_KEEP_SECS`].
    pub removed: Option<Removed>,
}

impl Applied {
    pub fn outcome(outcome: Outcome) -> Self {
        Self {
            outcome,
            removed: None,
        }
    }
}

/// One of the Mac's open tabs, by the space it is open in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTab {
    pub space: String,
    pub item: LibItem,
}

/// What the Mac's host gives the hub at each exchange: its name, the library
/// spaces, and its own open tabs, all read from memory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostView {
    pub name: String,
    pub spaces: Vec<LibSpace>,
    pub tabs: Vec<PresenceTab>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the browser could not read or change its spaces now")]
pub struct HostError;

/// The Mac's live library, behind the browser's own state. The hub calls it
/// for each exchange, one exchange at a time.
pub trait LibraryHost: Send + Sync {
    /// The spaces of the synced profile and this Mac's open tabs.
    fn read(&self) -> Result<HostView, HostError>;
    /// Applies one edit a linked device sent, by the rules of [`apply`];
    /// `careful` is the owner's careful mode. The hub handles
    /// [`Op::SetCarefulDeletes`] and [`Op::TrashRestore`] itself.
    fn apply(&self, op: &Op, careful: bool) -> Result<Applied, HostError>;
    /// What [`Self::apply`] would do with `op` now, changing nothing: the
    /// hub keeps what a delete will remove before the delete is made.
    fn preview(&self, op: &Op, careful: bool) -> Result<Applied, HostError>;
    /// Another device's open tabs, or the library, changed.
    fn devices_changed(&self);
}

/// A new id for a space or an item made on this device.
pub fn new_id() -> String {
    zephium_core::ids::ItemId::generate().to_string()
}

fn valid_ulid(id: &str) -> bool {
    zephium_core::ids::ItemId::parse(id).is_some()
}

fn valid_name(name: &str) -> bool {
    zephium_core::spaces::space_name(name).as_deref() == Some(name)
}

fn valid_web_url(url: &str) -> bool {
    url.len() <= MAX_URL_BYTES && zephium_core::navigation::is_allowed_str(url)
}

fn valid_title(title: &str) -> bool {
    title.len() <= MAX_TITLE_BYTES && !title.chars().any(char::is_control)
}

fn valid_folder(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= MAX_FOLDER_NAME_CHARS
        && !name.chars().any(char::is_control)
}

fn valid_item(item: &LibItem) -> bool {
    valid_id(&item.id)
        && !item.url.is_empty()
        && item.url.len() <= MAX_URL_BYTES
        && item.title.len() <= MAX_TITLE_BYTES
        && item
            .folder
            .as_deref()
            .is_none_or(|name| name.chars().count() <= MAX_FOLDER_NAME_CHARS)
}

fn valid_space(space: &LibSpace) -> bool {
    valid_id(&space.id)
        && space.name.len() <= MAX_TITLE_BYTES
        && space.essentials.len() + space.pinned.len() <= MAX_LIBRARY_ITEMS
        && space.essentials.iter().chain(&space.pinned).all(valid_item)
}

impl Op {
    /// Names each item `rebound` lists by its new id: `(old, new)`. True
    /// when the item the edit acts on was renamed.
    pub fn rebind(&mut self, rebound: &[(String, String)]) -> bool {
        let renamed = |id: &mut String| match rebound.iter().find(|(old, _)| old == id) {
            Some((_, new)) => {
                id.clone_from(new);
                true
            }
            None => false,
        };
        match self {
            Self::ItemAdd {
                before: Some(before),
                ..
            } => {
                renamed(before);
                false
            }
            Self::ItemMove { id, before, .. } => {
                if let Some(before) = before {
                    renamed(before);
                }
                renamed(id)
            }
            Self::ItemRemove { id, .. } => renamed(id),
            _ => false,
        }
    }

    /// The edit keeps every bound: ids made by [`new_id`], web addresses,
    /// trimmed space names and valid looks.
    pub fn is_valid(&self) -> bool {
        let before_ok = |before: &Option<String>| before.as_deref().is_none_or(valid_id);
        match self {
            Self::SpaceCreate {
                id,
                name,
                look,
                before,
            } => valid_ulid(id) && valid_name(name) && look.valid() && before_ok(before),
            Self::SpaceUpdate { id, name, look } => {
                valid_id(id)
                    && (name.is_some() || look.is_some())
                    && name.as_ref().is_none_or(|change| {
                        valid_name(&change.to) && change.from.len() <= MAX_TITLE_BYTES
                    })
                    && look.as_ref().is_none_or(|change| change.to.valid())
            }
            Self::SpaceReorder { id, before } => valid_id(id) && before_ok(before),
            Self::SpaceDelete { id } => valid_id(id),
            Self::ItemAdd {
                id,
                space,
                url,
                title,
                before,
                folder,
                ..
            } => {
                valid_ulid(id)
                    && valid_id(space)
                    && valid_web_url(url)
                    && valid_title(title)
                    && before_ok(before)
                    && folder.as_deref().is_none_or(valid_folder)
            }
            Self::ItemMove {
                id,
                space,
                before,
                expect_space,
                ..
            } => valid_id(id) && valid_id(space) && valid_id(expect_space) && before_ok(before),
            Self::ItemRemove { id, expect_url } => {
                valid_id(id) && !expect_url.is_empty() && expect_url.len() <= MAX_URL_BYTES
            }
            Self::SetCarefulDeletes { .. } => true,
            Self::TrashRestore { entry } => *entry > 0,
        }
    }
}

impl QueuedOp {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.id) && self.op.is_valid()
    }
}

impl Library {
    /// The document keeps its bounds; a phone refuses one that does not.
    pub fn is_valid(&self) -> bool {
        let items: usize = self
            .spaces
            .iter()
            .map(|space| space.essentials.len() + space.pinned.len())
            .sum();
        let mut ids = HashSet::new();
        let unique = self
            .spaces
            .iter()
            .flat_map(|space| {
                std::iter::once(space.id.as_str())
                    .chain(space.essentials.iter().map(|item| item.id.as_str()))
                    .chain(space.pinned.iter().map(|item| item.id.as_str()))
            })
            .all(|id| ids.insert(id));
        self.spaces.len() <= MAX_LIBRARY_SPACES
            && items <= MAX_LIBRARY_ITEMS
            && unique
            && self.spaces.iter().all(valid_space)
            && self.trash.len() <= MAX_TRASH_IN_DOCUMENT
            && self.trash.iter().all(|entry| {
                entry.id > 0 && entry.by.len() <= MAX_TITLE_BYTES && entry.removed.valid()
            })
    }

    /// The document as devices may hold it. An Essential or kept tab no
    /// device could take (an address longer than [`MAX_URL_BYTES`], say),
    /// and any past the room one document has, stays on the Mac alone, and a
    /// record of a delete lists only what a device can show; so one odd page
    /// never stops the sync of all the rest.
    pub fn shareable(mut self) -> Self {
        let mut room = LIBRARY_BYTES_BUDGET - TRASH_BYTES_BUDGET - SPACES_BYTES_SLACK;
        let mut fits = |item: &LibItem| {
            let size = serde_json::to_vec(item).map_or(usize::MAX, |body| body.len());
            let fits = valid_item(item) && size <= room;
            if fits {
                room -= size;
            }
            fits
        };
        for space in &mut self.spaces {
            space.essentials.retain(&mut fits);
            space.pinned.retain(&mut fits);
        }
        self.trash.retain_mut(|entry| match &mut entry.removed {
            Removed::Space { space, open } => {
                space.essentials.retain(valid_item);
                space.pinned.retain(valid_item);
                open.retain(valid_item);
                true
            }
            Removed::Item { item, .. } => valid_item(item),
        });
        self
    }

    fn space(&self, id: &str) -> Option<&LibSpace> {
        self.spaces.iter().find(|space| space.id == id)
    }

    fn space_mut(&mut self, id: &str) -> Option<&mut LibSpace> {
        self.spaces.iter_mut().find(|space| space.id == id)
    }

    fn item_count(&self) -> usize {
        self.spaces
            .iter()
            .map(|space| space.essentials.len() + space.pinned.len())
            .sum()
    }

    /// Where item `id` is: its space's index, its section, its index.
    fn find_item(&self, id: &str) -> Option<(usize, Section, usize)> {
        self.spaces.iter().enumerate().find_map(|(at, space)| {
            [Section::Essentials, Section::Pinned]
                .into_iter()
                .find_map(|section| {
                    let list = space.list(section)?;
                    let index = list.iter().position(|item| item.id == id)?;
                    Some((at, section, index))
                })
        })
    }

    /// Every item by id with where it sits.
    fn placements(&self) -> HashMap<&str, (&LibSpace, Section, &LibItem)> {
        let mut all = HashMap::new();
        for space in &self.spaces {
            for section in [Section::Essentials, Section::Pinned] {
                for item in space.list(section).into_iter().flatten() {
                    all.insert(item.id.as_str(), (space, section, item));
                }
            }
        }
        all
    }
}

fn insert_before<T>(list: &mut Vec<T>, value: T, before: Option<usize>) {
    let at = before.unwrap_or(list.len()).min(list.len());
    list.insert(at, value);
}

/// Applies one edit to `library`. `open` is the Mac's open tabs when the caller
/// keeps them (the Mac), or None (a phone, whose copy has none). `careful`
/// is the careful mode. [`Op::TrashRestore`] needs the record, which only
/// the Mac holds, so here it puts back what the document lists.
pub fn apply(
    library: &mut Library,
    op: &Op,
    careful: bool,
    mut open: Option<&mut Vec<OpenTab>>,
) -> Applied {
    let in_open = |open: &Option<&mut Vec<OpenTab>>, id: &str| {
        open.as_ref()
            .and_then(|tabs| tabs.iter().position(|tab| tab.item.id == id))
    };
    match op {
        Op::SpaceCreate {
            id,
            name,
            look,
            before,
        } => {
            if library.space(id).is_some() {
                return Applied::outcome(Outcome::Unchanged);
            }
            if library.spaces.len() >= MAX_LIBRARY_SPACES {
                return Applied::outcome(Outcome::Refused);
            }
            let at = before
                .as_deref()
                .and_then(|before| library.spaces.iter().position(|space| space.id == before));
            let space = LibSpace {
                id: id.clone(),
                name: name.clone(),
                look: look.clone(),
                essentials: Vec::new(),
                pinned: Vec::new(),
            };
            insert_before(&mut library.spaces, space, at);
            Applied::outcome(Outcome::Applied)
        }
        Op::SpaceUpdate { id, name, look } => {
            let Some(space) = library.space_mut(id) else {
                return Applied::outcome(Outcome::Refused);
            };
            let seen = name.as_ref().is_none_or(|change| change.from == space.name)
                && look.as_ref().is_none_or(|change| change.from == space.look);
            let already = name.as_ref().is_none_or(|change| change.to == space.name)
                && look.as_ref().is_none_or(|change| change.to == space.look);
            if already {
                return Applied::outcome(Outcome::Unchanged);
            }
            if !seen {
                return Applied::outcome(Outcome::Conflict);
            }
            if let Some(change) = name {
                space.name.clone_from(&change.to);
            }
            if let Some(change) = look {
                space.look = change.to.clone();
            }
            Applied::outcome(Outcome::Applied)
        }
        Op::SpaceReorder { id, before } => {
            let Some(from) = library.spaces.iter().position(|space| space.id == *id) else {
                return Applied::outcome(Outcome::Refused);
            };
            let order: Vec<String> = library
                .spaces
                .iter()
                .map(|space| space.id.clone())
                .collect();
            let space = library.spaces.remove(from);
            let at = before
                .as_deref()
                .filter(|before| *before != id)
                .and_then(|before| library.spaces.iter().position(|space| space.id == before));
            insert_before(&mut library.spaces, space, at);
            let moved = library
                .spaces
                .iter()
                .map(|space| &space.id)
                .ne(order.iter());
            Applied::outcome(if moved {
                Outcome::Applied
            } else {
                Outcome::Unchanged
            })
        }
        Op::SpaceDelete { id } => {
            let Some(at) = library.spaces.iter().position(|space| space.id == *id) else {
                return Applied::outcome(Outcome::Unchanged);
            };
            if library.spaces.len() == 1 {
                return Applied::outcome(Outcome::Refused);
            }
            let open_here = open
                .as_ref()
                .is_some_and(|tabs| tabs.iter().any(|tab| tab.space == *id));
            if careful && (!library.spaces[at].is_empty() || open_here) {
                return Applied::outcome(Outcome::Refused);
            }
            let space = library.spaces.remove(at);
            let mut closed = Vec::new();
            if let Some(tabs) = open.as_deref_mut() {
                tabs.retain(|tab| {
                    if tab.space == *id {
                        closed.push(tab.item.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            Applied {
                outcome: Outcome::Applied,
                removed: Some(Removed::Space {
                    space,
                    open: closed,
                }),
            }
        }
        Op::ItemAdd {
            id,
            space,
            section,
            url,
            title,
            before,
            folder,
        } => {
            if library.find_item(id).is_some() || in_open(&open, id).is_some() {
                return Applied::outcome(Outcome::Unchanged);
            }
            let target = if library.space(space).is_some() {
                space.clone()
            } else {
                match library.spaces.first() {
                    Some(first) => first.id.clone(),
                    None => return Applied::outcome(Outcome::Refused),
                }
            };
            let item = LibItem {
                id: id.clone(),
                url: url.clone(),
                title: title.clone(),
                folder: folder.clone(),
            };
            if *section == Section::Open {
                if let Some(tabs) = open {
                    if tabs
                        .iter()
                        .any(|tab| tab.space == target && tab.item.url == *url)
                    {
                        return Applied::outcome(Outcome::Unchanged);
                    }
                    tabs.push(OpenTab {
                        space: target,
                        item,
                    });
                }
                return Applied::outcome(Outcome::Applied);
            }
            let full = library.item_count() >= MAX_LIBRARY_ITEMS;
            let Some(list) = library
                .space_mut(&target)
                .and_then(|space| space.list_mut(*section))
            else {
                return Applied::outcome(Outcome::Refused);
            };
            if list.iter().any(|kept| kept.url == *url) {
                return Applied::outcome(Outcome::Unchanged);
            }
            if full {
                return Applied::outcome(Outcome::Refused);
            }
            let at = before
                .as_deref()
                .and_then(|before| list.iter().position(|kept| kept.id == before));
            insert_before(list, item, at);
            Applied::outcome(Outcome::Applied)
        }
        Op::ItemMove {
            id,
            space,
            section,
            before,
            expect_space,
        } => {
            // Where it is now: in the library, or among the Mac's open tabs.
            let found = match library.find_item(id) {
                Some((at, from_section, index)) => {
                    let from = &library.spaces[at];
                    from.list(from_section)
                        .map(|list| (from.id.clone(), from_section, list[index].clone()))
                }
                None => in_open(&open, id).and_then(|index| {
                    let tab = open.as_ref().map(|tabs| tabs[index].clone())?;
                    Some((tab.space, Section::Open, tab.item))
                }),
            };
            let Some((from_space, from_section, item)) = found else {
                return Applied::outcome(Outcome::Refused);
            };
            if from_space != *expect_space {
                return Applied::outcome(Outcome::Conflict);
            }
            if library.space(space).is_none()
                || (from_section == Section::Open
                    && *section != Section::Open
                    && library.item_count() >= MAX_LIBRARY_ITEMS)
            {
                return Applied::outcome(Outcome::Refused);
            }
            let was = (library.clone(), open.as_deref().cloned());
            // An Essential or kept tab that becomes an open tab leaves the
            // other devices; the record names it under a new id, as the open
            // tab keeps its own.
            let unkept = (from_section != Section::Open && *section == Section::Open && !careful)
                .then(|| Removed::Item {
                    space: from_space.clone(),
                    space_name: library
                        .space(&from_space)
                        .map(|held| held.name.clone())
                        .unwrap_or_default(),
                    section: from_section,
                    item: LibItem {
                        id: new_id(),
                        ..item.clone()
                    },
                });
            // Take it out, then put it in its new place.
            if from_section == Section::Open {
                if let Some(tabs) = open.as_deref_mut() {
                    tabs.retain(|tab| tab.item.id != *id);
                }
            } else if let Some(list) = library
                .space_mut(&from_space)
                .and_then(|from| from.list_mut(from_section))
            {
                list.retain(|kept| kept.id != *id);
            }
            if *section == Section::Open {
                if let Some(tabs) = open.as_deref_mut() {
                    tabs.push(OpenTab {
                        space: space.clone(),
                        item,
                    });
                }
            } else if let Some(list) = library
                .space_mut(space)
                .and_then(|target| target.list_mut(*section))
            {
                let at = before
                    .as_deref()
                    .and_then(|before| list.iter().position(|kept| kept.id == before));
                insert_before(list, item, at);
            }
            let moved = was.0 != *library || was.1 != open.as_deref().cloned();
            if !moved {
                return Applied::outcome(Outcome::Unchanged);
            }
            Applied {
                outcome: Outcome::Applied,
                removed: unkept,
            }
        }
        Op::ItemRemove { id, expect_url } => {
            if let Some((at, section, index)) = library.find_item(id) {
                let space = &library.spaces[at];
                let Some(item) = space.list(section).map(|list| list[index].clone()) else {
                    return Applied::outcome(Outcome::Refused);
                };
                if item.url != *expect_url {
                    return Applied::outcome(Outcome::Conflict);
                }
                let (space_id, space_name) = (space.id.clone(), space.name.clone());
                if let Some(list) = library.spaces[at].list_mut(section) {
                    list.remove(index);
                }
                if careful {
                    // Nothing is lost: it stays open, unloaded, where it was.
                    if let Some(tabs) = open {
                        tabs.push(OpenTab {
                            space: space_id,
                            item,
                        });
                    }
                    return Applied::outcome(Outcome::Applied);
                }
                return Applied {
                    outcome: Outcome::Applied,
                    removed: Some(Removed::Item {
                        space: space_id,
                        space_name,
                        section,
                        item,
                    }),
                };
            }
            let Some(index) = in_open(&open, id) else {
                return Applied::outcome(Outcome::Unchanged);
            };
            let Some(tabs) = open else {
                return Applied::outcome(Outcome::Unchanged);
            };
            if tabs[index].item.url != *expect_url {
                return Applied::outcome(Outcome::Conflict);
            }
            if careful {
                return Applied::outcome(Outcome::Unchanged);
            }
            let tab = tabs.remove(index);
            let space_name = library
                .space(&tab.space)
                .map(|space| space.name.clone())
                .unwrap_or_default();
            Applied {
                outcome: Outcome::Applied,
                removed: Some(Removed::Item {
                    space: tab.space,
                    space_name,
                    section: Section::Open,
                    item: tab.item,
                }),
            }
        }
        Op::SetCarefulDeletes { careful } => {
            if library.settings.careful_deletes == *careful {
                return Applied::outcome(Outcome::Unchanged);
            }
            library.settings.careful_deletes = *careful;
            Applied::outcome(Outcome::Applied)
        }
        Op::TrashRestore { entry } => {
            let Some(at) = library.trash.iter().position(|kept| kept.id == *entry) else {
                return Applied::outcome(Outcome::Refused);
            };
            let record = library.trash.remove(at);
            for op in record.removed.restore_ops() {
                apply(library, &op, careful, open.as_deref_mut());
            }
            Applied::outcome(Outcome::Applied)
        }
    }
}

/// A phone's copy of the library: the Mac's last document and the edits made
/// here that the Mac has not answered yet. The mobile app saves it as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneLibrary {
    /// The Mac the copy came from; another Mac starts the copy over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_id: Option<String>,
    /// The version of [`Self::confirmed`], sent as `have`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub confirmed: Library,
    #[serde(default)]
    pub queue: Vec<QueuedOp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LibraryError {
    #[error("the edit breaks a library bound")]
    Invalid,
    #[error("too many edits wait to reach the Mac")]
    QueueFull,
}

/// An item that left the library by another device's doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovedItem {
    pub space: String,
    pub space_name: String,
    pub section: Section,
    pub item: LibItem,
}

/// What a merge changed in what the phone shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// The document the phone shows changed.
    pub changed: bool,
    /// Items removed by another device. In the careful mode the phone keeps
    /// each as an unloaded open tab; otherwise they are gone here too, and
    /// the Mac's record of synced deletes holds them.
    pub removed: Vec<RemovedItem>,
    /// Spaces removed by another device (their items are in `removed`).
    pub removed_spaces: Vec<LibSpace>,
    /// This phone's edits the Mac did not take, with why.
    pub declined: Vec<(QueuedOp, Outcome)>,
    /// The careful mode, as the merged document says.
    pub careful: bool,
    /// Items the Mac closed and kept unloaded, under a new id at the same
    /// place, as `(old, new)`. Queued edits already name the new id.
    pub rebound: Vec<(String, String)>,
}

/// Items of `was` that `now` holds at the same place and address under an
/// id `was` did not have, as `(old, new)`: closing an Essential or kept tab
/// on the Mac only unloads it, under a new id.
fn reloaded(was: &Library, now: &Library) -> Vec<(String, String)> {
    let had = was.placements();
    let holds = now.placements();
    let fresh: HashMap<(&str, Section, &str), &str> = holds
        .iter()
        .filter(|(id, _)| !had.contains_key(*id))
        .map(|(id, (space, section, item))| ((space.id.as_str(), *section, item.url.as_str()), *id))
        .collect();
    had.iter()
        .filter(|(id, _)| !holds.contains_key(*id))
        .filter_map(|(id, (space, section, item))| {
            fresh
                .get(&(space.id.as_str(), *section, item.url.as_str()))
                .map(|new| ((*id).to_owned(), (*new).to_owned()))
        })
        .collect()
}

impl PhoneLibrary {
    /// What the phone shows: the Mac's document with the queued edits on top.
    pub fn view(&self) -> Library {
        let mut view = self.confirmed.clone();
        for queued in &self.queue {
            let careful = view.settings.careful_deletes;
            apply(&mut view, &queued.op, careful, None);
        }
        view
    }

    /// Makes an edit here at once and queues it for the Mac. An edit that
    /// changes nothing here is not queued.
    pub fn edit(&mut self, op: Op) -> Result<Outcome, LibraryError> {
        self.edit_with_id(new_id(), op)
    }

    fn edit_with_id(&mut self, id: String, op: Op) -> Result<Outcome, LibraryError> {
        let queued = QueuedOp { id, op };
        if !queued.is_valid() {
            return Err(LibraryError::Invalid);
        }
        if self.queue.len() >= MAX_QUEUED_OPS {
            return Err(LibraryError::QueueFull);
        }
        let mut view = self.view();
        let careful = view.settings.careful_deletes;
        let outcome = apply(&mut view, &queued.op, careful, None).outcome;
        if outcome == Outcome::Applied {
            self.queue.push(queued);
        }
        Ok(outcome)
    }

    /// The edits the next request carries, oldest first.
    pub fn outgoing(&self) -> Vec<QueuedOp> {
        self.queue
            .iter()
            .take(MAX_OPS_PER_MESSAGE)
            .cloned()
            .collect()
    }

    /// Starts over for another Mac: its document is not this one. Queued
    /// edits stay; the new Mac answers each by its own state.
    pub fn bind(&mut self, mac_id: &str) {
        if self.mac_id.as_deref() != Some(mac_id) {
            self.mac_id = Some(mac_id.to_owned());
            self.version = None;
            self.confirmed = Library::default();
        }
    }

    /// Takes the Mac's answer: answered edits leave the queue, the Mac's
    /// document replaces the copy when it sent one, and the edits still
    /// queued apply again on top. `library` None means unchanged.
    pub fn merge(
        &mut self,
        version: String,
        library: Option<Library>,
        results: &[OpResult],
    ) -> MergeReport {
        let before = self.view();
        let mut report = MergeReport {
            rebound: library
                .as_ref()
                .map(|next| reloaded(&self.confirmed, next))
                .unwrap_or_default(),
            ..MergeReport::default()
        };
        let mut again = Vec::new();
        for result in results {
            if let Some(at) = self.queue.iter().position(|queued| queued.id == result.id) {
                let mut queued = self.queue.remove(at);
                // It reached the Mac under an id the Mac had just replaced:
                // it goes again, as a new edit, under the new one.
                if result.outcome != Outcome::Applied && queued.op.rebind(&report.rebound) {
                    again.push(QueuedOp {
                        id: new_id(),
                        op: queued.op,
                    });
                    continue;
                }
                if matches!(result.outcome, Outcome::Conflict | Outcome::Refused) {
                    report.declined.push((queued, result.outcome));
                }
            }
        }
        for queued in &mut self.queue {
            queued.op.rebind(&report.rebound);
        }
        again.append(&mut self.queue);
        self.queue = again;
        if let Some(library) = library {
            self.confirmed = library;
        }
        self.version = Some(version);
        let after = self.view();
        report.changed = before != after;
        report.careful = after.settings.careful_deletes;
        // Own removals are gone from both views, so what is missing only
        // now went by another device's doing; but for what this phone made
        // and the Mac did not take, which `declined` reports.
        let own: HashSet<String> = report
            .declined
            .iter()
            .filter_map(|(queued, _)| match &queued.op {
                Op::ItemAdd { id, .. } | Op::SpaceCreate { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        let kept = after.placements();
        let had = before.placements();
        // Closing an Essential on the Mac only unloads it, under a new id: an
        // address its space and section still hold under an id this phone
        // did not have was not removed.
        let reloaded: HashSet<(&str, Section, &str)> = kept
            .iter()
            .filter(|(id, _)| !had.contains_key(*id))
            .map(|(_, (space, section, item))| (space.id.as_str(), *section, item.url.as_str()))
            .collect();
        for (id, (space, section, item)) in had {
            if kept.contains_key(id)
                || own.contains(id)
                || reloaded.contains(&(space.id.as_str(), section, item.url.as_str()))
            {
                continue;
            }
            report.removed.push(RemovedItem {
                space: space.id.clone(),
                space_name: space.name.clone(),
                section,
                item: item.clone(),
            });
        }
        // Keep the sidebar's order: spaces as listed, then sections, then items.
        let order: HashMap<&str, usize> = before
            .spaces
            .iter()
            .flat_map(|space| {
                space
                    .essentials
                    .iter()
                    .chain(&space.pinned)
                    .map(|item| item.id.as_str())
            })
            .enumerate()
            .map(|(at, id)| (id, at))
            .collect();
        report
            .removed
            .sort_by_key(|removed| order.get(removed.item.id.as_str()).copied());
        report.removed_spaces = before
            .spaces
            .iter()
            .filter(|space| after.space(&space.id).is_none() && !own.contains(&space.id))
            .cloned()
            .collect();
        report
    }
}

#[cfg(test)]
pub(crate) mod tests;
