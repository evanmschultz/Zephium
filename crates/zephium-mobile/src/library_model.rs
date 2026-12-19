//! The phone's library: the shared spaces with their Essentials and kept
//! tabs, which space each of this device's tabs is in, and what is open on
//! the other linked devices. Pure data; [`crate::library_sync`] runs it
//! behind a lock and [`crate::library_store`] keeps it in `library.json`.
//!
//! Spaces are the Mac's spaces: this device shows the copy the last exchange
//! brought ([`PhoneLibrary`]) with its own edits not yet answered on top. A
//! tab belongs to one space. A tab with no space yet (every tab saved before
//! spaces existed) or whose space is gone shows in the first space; the first
//! exchange that brings spaces puts the unplaced ones there for good.
//!
//! Deletes sync (see [`zephium_sync::library`]). This device never closes
//! one of its own tabs because of what another device did: a tab opened from
//! an Essential that was removed elsewhere stays open as a plain tab, and
//! tabs in a space deleted elsewhere show in the first space.

use std::collections::{BTreeMap, HashMap, HashSet};

use zephium_core::item::MAX_PAGE_TITLE_CHARS;
use zephium_core::spaces::SpaceLook;
use zephium_sync::client::StateSync;
use zephium_sync::library::{
    self, Change, LibItem, LibSpace, Library, LibraryError, Op, Outcome, PhoneLibrary, QueuedOp,
    Removed, Section,
};
use zephium_sync::presence::{DeviceView, Presence, PresenceTab};

use crate::library_contract::{
    DeleteRefusal, DeleteTarget, DeleteWarning, DeviceTabs, ItemView, LibraryState,
    LibrarySyncView, RemoteTab, Shelf, SpaceView, TrashKind, TrashView, RESTORE_DAYS,
};
use crate::library_store::{SavedLibrary, SavedTabPlace};

/// Longest address kept, as the sync wire bounds it.
const MAX_URL_BYTES: usize = 8 * 1024;

/// The id of the one space a device has before it links with a Mac. Its
/// pages go to the Mac's first space at linking, and its tabs with them.
pub const LOCAL_SPACE_ID: &str = "local";
/// The local space's name, as a new profile's first space on the Mac.
const LOCAL_SPACE_NAME: &str = "Personal";

/// One of this device's tabs as the app's tab list has it, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabRef<'a> {
    pub id: &'a str,
    pub url: &'a str,
    pub title: &'a str,
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlacedTab {
    id: String,
    url: String,
    title: String,
    private: bool,
    /// The space it was opened in or moved to; None before any space.
    space: Option<String>,
    /// The Essential or kept tab it was opened from.
    item: Option<String>,
}

/// What the app does to its tab list after a library change. After an
/// [`TabEffect::Open`] it hands the new tab's id to
/// [`LibraryModel::place_tab`] with the space and item named here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabEffect {
    /// Opens a tab; `activate` false opens it in the background, unloaded
    /// until shown.
    Open {
        url: String,
        title: String,
        space: Option<String>,
        item: Option<String>,
        activate: bool,
    },
    Activate {
        tab_id: String,
    },
    /// Closes a tab, as the person closing it would (it can be reopened).
    Close {
        tab_id: String,
    },
}

/// What [`LibraryModel::sync_tabs`] found changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabsChange {
    /// What `library.json` keeps changed: save it.
    pub placement: bool,
    /// The open tabs other devices see changed, beyond their titles: sync
    /// soon. A title alone goes with the next sync, so a page that keeps
    /// retitling itself does not keep the phone syncing.
    pub presence: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LibraryModelError {
    #[error("that space no longer exists")]
    UnknownSpace,
    #[error("that page is no longer kept")]
    UnknownItem,
    #[error("that tab is closed")]
    UnknownTab,
    #[error("a space needs a name")]
    EmptyName,
    #[error("only web pages can be kept")]
    NotWebPage,
    #[error("there is no space yet: link your Mac, or make a space")]
    NoSpace,
    #[error("too many changes wait to reach your Mac; sync first")]
    QueueFull,
    #[error("the change breaks a limit of spaces and kept pages")]
    Invalid,
    #[error("the change is not possible now")]
    Refused,
    #[error("it was changed on another device first")]
    Conflict,
    #[error("every device keeps at least one space")]
    LastSpace,
    #[error("in careful mode only an empty space can be deleted")]
    NotEmpty,
}

impl From<LibraryError> for LibraryModelError {
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::Invalid => Self::Invalid,
            LibraryError::QueueFull => Self::QueueFull,
        }
    }
}

/// A finished edit: whether it changed anything, and what the app does to
/// its tabs because of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edited {
    pub changed: bool,
    pub effects: Vec<TabEffect>,
}

impl Edited {
    fn of(outcome: Outcome) -> Self {
        Self {
            changed: outcome == Outcome::Applied,
            effects: Vec::new(),
        }
    }
}

/// One exchange in flight: a copy of the library it works on, and the
/// presence it sends. Made by [`LibraryModel::begin_exchange`] under the
/// lock; the exchange runs without it.
#[derive(Debug, Clone)]
pub struct ExchangeTicket {
    library: PhoneLibrary,
    presence: Option<Presence>,
    published: Presence,
    queued: HashSet<String>,
}

impl ExchangeTicket {
    pub fn library_mut(&mut self) -> &mut PhoneLibrary {
        &mut self.library
    }

    /// The open tabs to send; None when the Mac already has them.
    pub fn presence(&self) -> Option<Presence> {
        self.presence.clone()
    }
}

/// What one exchange changed here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExchangeOutcome {
    /// What the chrome shows changed: emit the state.
    pub changed: bool,
    /// The Mac is from before shared spaces.
    pub unsupported: bool,
    /// This device's open tabs changed while the exchange ran (or gained
    /// their spaces from it): tell the schedule, so they go soon.
    pub resend: bool,
    pub effects: Vec<TabEffect>,
    /// Short messages for the notice the chrome shows.
    pub notices: Vec<String>,
}

#[derive(Debug, Default)]
pub struct LibraryModel {
    library: PhoneLibrary,
    current_space: Option<String>,
    tabs: Vec<PlacedTab>,
    active_tab: Option<String>,
    /// Places read from `library.json`, waiting for the restored tabs.
    restoring: Vec<SavedTabPlace>,
    /// Places named before the tab list showed the tab.
    pending: HashMap<String, (Option<String>, Option<String>)>,
    devices: Vec<DeviceView>,
    mac_supported: Option<bool>,
    last_exchange_at: Option<i64>,
    /// The open tabs the Mac took last, in this run of the app.
    published: Option<Presence>,
    /// The first exchange with a Mac runs: edits made meanwhile queue, so
    /// they reach the Mac after what this device sent it.
    linking: bool,
}

/// Open tabs without their titles.
fn untitled(presence: &Presence) -> Vec<(&str, Option<&str>, bool)> {
    presence
        .tabs
        .iter()
        .map(|tab| (tab.url.as_str(), tab.space.as_deref(), tab.active))
        .collect()
}

fn clean_title(title: &str) -> String {
    title
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_PAGE_TITLE_CHARS)
        .collect()
}

fn web_page(url: &str) -> bool {
    url.len() <= MAX_URL_BYTES && zephium_core::navigation::is_allowed_str(url)
}

fn has_space(view: &Library, id: &str) -> bool {
    view.spaces.iter().any(|space| space.id == id)
}

/// The space `space` names if it still exists, else the first space.
fn resolve(view: &Library, space: Option<&str>) -> Option<String> {
    space
        .filter(|id| has_space(view, id))
        .or_else(|| view.spaces.first().map(|space| space.id.as_str()))
        .map(str::to_owned)
}

fn find_item<'a>(view: &'a Library, id: &str) -> Option<(&'a LibSpace, Shelf, &'a LibItem)> {
    view.spaces.iter().find_map(|space| {
        [
            (Shelf::Essentials, &space.essentials),
            (Shelf::Pinned, &space.pinned),
        ]
        .into_iter()
        .find_map(|(shelf, list)| {
            list.iter()
                .find(|item| item.id == id)
                .map(|item| (space, shelf, item))
        })
    })
}

fn item_views(list: &[LibItem], confirmed: &HashSet<&str>) -> Vec<ItemView> {
    list.iter()
        .map(|item| ItemView {
            id: item.id.clone(),
            url: item.url.clone(),
            title: item.title.clone(),
            folder: item.folder.clone(),
            pending: !confirmed.contains(item.id.as_str()),
        })
        .collect()
}

fn trash_view(entry: &library::TrashEntry) -> TrashView {
    let (kind, name, url, space_name, count) = match &entry.removed {
        Removed::Space { space, open } => (
            TrashKind::Space,
            space.name.clone(),
            None,
            space.name.clone(),
            space.essentials.len() + space.pinned.len() + open.len(),
        ),
        Removed::Item {
            space_name, item, ..
        } => (
            TrashKind::Item,
            if item.title.is_empty() {
                item.url.clone()
            } else {
                item.title.clone()
            },
            Some(item.url.clone()),
            space_name.clone(),
            1,
        ),
    };
    TrashView {
        id: entry.id,
        removed_at: entry.removed_at,
        by: entry.by.clone(),
        kind,
        name,
        url,
        space_name,
        count,
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

impl LibraryModel {
    pub fn from_saved(saved: SavedLibrary) -> Self {
        let mut model = Self {
            library: saved.library,
            current_space: saved.current_space,
            restoring: saved.tabs,
            devices: saved.devices,
            mac_supported: saved.mac_supported,
            last_exchange_at: saved.last_exchange_at,
            ..Self::default()
        };
        model.settle();
        model
    }

    /// What `library.json` keeps.
    pub fn to_saved(&self) -> SavedLibrary {
        SavedLibrary {
            library: self.library.clone(),
            current_space: self.current_space.clone(),
            tabs: self.saved_places(),
            devices: self.devices.clone(),
            mac_supported: self.mac_supported,
            last_exchange_at: self.last_exchange_at,
            ..SavedLibrary::default()
        }
    }

    fn saved_places(&self) -> Vec<SavedTabPlace> {
        // Before the restored tabs arrive, the file's own places stay.
        if self.tabs.is_empty() && !self.restoring.is_empty() {
            return self.restoring.clone();
        }
        self.tabs
            .iter()
            .filter(|tab| !tab.private)
            .map(|tab| SavedTabPlace {
                url: tab.url.clone(),
                space: tab.space.clone(),
                item: tab.item.clone(),
            })
            .collect()
    }

    /// The spaces and items this device shows: the Mac's copy with this
    /// device's unanswered edits on top.
    pub fn view(&self) -> Library {
        self.library.view()
    }

    pub fn phone_library(&self) -> &PhoneLibrary {
        &self.library
    }

    /// The space this device shows; None while there is no space.
    pub fn current_space(&self) -> Option<String> {
        resolve(&self.view(), self.current_space.as_deref())
    }

    /// The space tab `id` shows in.
    pub fn space_of(&self, tab_id: &str) -> Option<String> {
        let view = self.view();
        let tab = self.tabs.iter().find(|tab| tab.id == tab_id)?;
        resolve(&view, tab.space.as_deref())
    }

    /// Gives a device that never linked its one local space, and puts tabs
    /// that have no space yet, or are in the local space once a Mac's spaces
    /// replaced it, in the first space.
    fn settle(&mut self) {
        if self.library.mac_id.is_none() && self.library.view().spaces.is_empty() {
            self.library.confirmed.spaces.push(LibSpace {
                id: LOCAL_SPACE_ID.to_owned(),
                name: LOCAL_SPACE_NAME.to_owned(),
                look: SpaceLook::default(),
                essentials: Vec::new(),
                pinned: Vec::new(),
            });
        }
        let view = self.view();
        let Some(first) = view.spaces.first().map(|space| space.id.clone()) else {
            return;
        };
        let local_gone = !has_space(&view, LOCAL_SPACE_ID);
        let unplaced = |space: &Option<String>| match space.as_deref() {
            None => true,
            Some(id) => local_gone && id == LOCAL_SPACE_ID,
        };
        for tab in &mut self.tabs {
            if unplaced(&tab.space) {
                tab.space = Some(first.clone());
            }
        }
        for place in &mut self.restoring {
            if unplaced(&place.space) {
                place.space = Some(first.clone());
            }
        }
        for (space, _) in self.pending.values_mut() {
            if local_gone && space.as_deref() == Some(LOCAL_SPACE_ID) {
                *space = Some(first.clone());
            }
        }
        if unplaced(&self.current_space) {
            self.current_space = Some(first);
        }
    }

    /// Whether this device has never exchanged with a Mac: its edits are
    /// its own until it links, and then go to the Mac
    /// ([`Self::begin_exchange`]).
    fn unlinked(&self) -> bool {
        self.library.mac_id.is_none() && self.library.queue.is_empty() && !self.linking
    }

    /// The first exchange ended without the Mac's document: what this device
    /// queued meanwhile is its own again.
    fn end_linking(&mut self) {
        self.linking = false;
        if self.library.mac_id.is_some() {
            return;
        }
        let queued = std::mem::take(&mut self.library.queue);
        for queued in queued {
            let careful = self.library.confirmed.settings.careful_deletes;
            library::apply(&mut self.library.confirmed, &queued.op, careful, None);
        }
    }

    /// The exchange [`Self::begin_exchange`] started failed.
    pub fn abandon_exchange(&mut self) {
        self.end_linking();
        self.settle();
    }

    /// Shows the space of the tab in front when that tab is in another
    /// space, as after a tab of another space was opened or switched to.
    /// Returns whether the space shown changed.
    pub fn follow_active(&mut self) -> bool {
        let Some(active) = self.active_tab.clone() else {
            return false;
        };
        let Some(space) = self.space_of(&active) else {
            return false;
        };
        if self.current_space().as_deref() == Some(space.as_str()) {
            return false;
        }
        self.current_space = Some(space);
        true
    }

    /// This device's tabs in space `space`, in the tab list's order.
    pub fn tabs_in_space(&self, space: &str) -> Vec<String> {
        self.tabs_in(&self.view(), space)
    }

    pub fn select_space(&mut self, id: &str) -> Result<Edited, LibraryModelError> {
        if !has_space(&self.view(), id) {
            return Err(LibraryModelError::UnknownSpace);
        }
        let changed = self.current_space.as_deref() != Some(id);
        self.current_space = Some(id.to_owned());
        Ok(Edited {
            changed,
            effects: Vec::new(),
        })
    }

    /// Takes the tabs restored at launch, in order: each gets the place
    /// `library.json` kept for it, matched by address; a tab saved before
    /// spaces existed goes to the first space. Call once, before
    /// [`Self::sync_tabs`].
    pub fn restore_tabs(&mut self, tabs: &[TabRef<'_>], active: Option<&str>) -> TabsChange {
        let mut places = std::mem::take(&mut self.restoring);
        for tab in tabs.iter().filter(|tab| !tab.private && !is_applet(tab)) {
            if self.pending.contains_key(tab.id) || self.tabs.iter().any(|t| t.id == tab.id) {
                continue;
            }
            if let Some(at) = places.iter().position(|place| place.url == tab.url) {
                let place = places.remove(at);
                self.pending
                    .insert(tab.id.to_owned(), (place.space, place.item));
            } else {
                self.pending.insert(tab.id.to_owned(), (None, None));
            }
        }
        let change = self.sync_tabs(tabs, active);
        self.settle();
        change
    }

    /// Takes the app's tab list after any change to it: new tabs go to the
    /// current space (or the place [`Self::place_tab`] named), closed ones
    /// leave. An applet's tab is in no space: applets sit beside the spaces.
    pub fn sync_tabs(&mut self, tabs: &[TabRef<'_>], active: Option<&str>) -> TabsChange {
        let view = self.view();
        let before_places = self.saved_places();
        let before_presence = self.presence_in(&view);
        let current = resolve(&view, self.current_space.as_deref());
        let mut known: HashMap<String, PlacedTab> = std::mem::take(&mut self.tabs)
            .into_iter()
            .map(|tab| (tab.id.clone(), tab))
            .collect();
        let mut pending = std::mem::take(&mut self.pending);
        self.tabs = tabs
            .iter()
            .filter(|tab| !is_applet(tab))
            .map(|tab| {
                let (space, item) = match known.remove(tab.id) {
                    Some(placed) => (placed.space, placed.item),
                    None => pending
                        .remove(tab.id)
                        .unwrap_or_else(|| (current.clone(), None)),
                };
                PlacedTab {
                    id: tab.id.to_owned(),
                    url: tab.url.to_owned(),
                    title: tab.title.to_owned(),
                    private: tab.private,
                    space,
                    item,
                }
            })
            .collect();
        // A place named for a tab the list has not shown yet waits for it.
        self.pending = pending;
        self.active_tab = active
            .filter(|id| self.tabs.iter().any(|tab| tab.id == *id))
            .map(str::to_owned);
        TabsChange {
            placement: before_places != self.saved_places(),
            presence: untitled(&before_presence) != untitled(&self.presence_in(&view)),
        }
    }

    /// Names the space and item of a tab the app opened for a
    /// [`TabEffect::Open`]. The tab may be in the list already or not yet.
    pub fn place_tab(&mut self, tab_id: &str, space: Option<String>, item: Option<String>) {
        match self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            Some(tab) => {
                tab.space = space.or_else(|| tab.space.take());
                tab.item = item;
            }
            None => {
                self.pending.insert(tab_id.to_owned(), (space, item));
            }
        }
    }

    pub fn move_tab(&mut self, tab_id: &str, space: &str) -> Result<Edited, LibraryModelError> {
        if !has_space(&self.view(), space) {
            return Err(LibraryModelError::UnknownSpace);
        }
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or(LibraryModelError::UnknownTab)?;
        let changed = tab.space.as_deref() != Some(space);
        tab.space = Some(space.to_owned());
        Ok(Edited {
            changed,
            effects: Vec::new(),
        })
    }

    /// This device's open tabs as other devices see them: never a private
    /// tab, the tab in front first.
    pub fn presence(&self) -> Presence {
        self.presence_in(&self.view())
    }

    fn presence_in(&self, view: &Library) -> Presence {
        Presence::bounded(
            self.tabs
                .iter()
                .filter(|tab| !tab.private)
                .map(|tab| PresenceTab {
                    url: tab.url.clone(),
                    title: clean_title(&tab.title),
                    space: resolve(view, tab.space.as_deref()),
                    active: self.active_tab.as_deref() == Some(tab.id.as_str()),
                }),
        )
    }

    fn edit(&mut self, op: Op) -> Result<Outcome, LibraryModelError> {
        let outcome = if self.unlinked() {
            // No Mac yet: the change is this device's own, made at once
            // with nothing to wait for.
            if !op.is_valid() {
                return Err(LibraryModelError::Invalid);
            }
            let careful = self.library.confirmed.settings.careful_deletes;
            library::apply(&mut self.library.confirmed, &op, careful, None).outcome
        } else {
            self.library.edit(op)?
        };
        match outcome {
            Outcome::Conflict => Err(LibraryModelError::Conflict),
            Outcome::Refused => Err(LibraryModelError::Refused),
            outcome => Ok(outcome),
        }
    }

    fn space_name(name: &str) -> Result<String, LibraryModelError> {
        zephium_core::spaces::space_name(name).ok_or(LibraryModelError::EmptyName)
    }

    /// Makes a space, last, and shows it. Returns its id.
    pub fn create_space(
        &mut self,
        name: &str,
        look: SpaceLook,
    ) -> Result<String, LibraryModelError> {
        let name = Self::space_name(name)?;
        if !look.valid() {
            return Err(LibraryModelError::Invalid);
        }
        let id = library::new_id();
        self.edit(Op::SpaceCreate {
            id: id.clone(),
            name,
            look,
            before: None,
        })?;
        self.current_space = Some(id.clone());
        self.settle();
        Ok(id)
    }

    pub fn rename_space(&mut self, id: &str, name: &str) -> Result<Edited, LibraryModelError> {
        let name = Self::space_name(name)?;
        let view = self.view();
        let space = view
            .spaces
            .iter()
            .find(|space| space.id == id)
            .ok_or(LibraryModelError::UnknownSpace)?;
        if space.name == name {
            return Ok(Edited::default());
        }
        let outcome = self.edit(Op::SpaceUpdate {
            id: id.to_owned(),
            name: Some(Change {
                from: space.name.clone(),
                to: name,
            }),
            look: None,
        })?;
        Ok(Edited::of(outcome))
    }

    pub fn set_space_look(
        &mut self,
        id: &str,
        look: SpaceLook,
    ) -> Result<Edited, LibraryModelError> {
        if !look.valid() {
            return Err(LibraryModelError::Invalid);
        }
        let view = self.view();
        let space = view
            .spaces
            .iter()
            .find(|space| space.id == id)
            .ok_or(LibraryModelError::UnknownSpace)?;
        if space.look == look {
            return Ok(Edited::default());
        }
        let outcome = self.edit(Op::SpaceUpdate {
            id: id.to_owned(),
            name: None,
            look: Some(Change {
                from: space.look.clone(),
                to: look,
            }),
        })?;
        Ok(Edited::of(outcome))
    }

    pub fn reorder_space(
        &mut self,
        id: &str,
        before: Option<&str>,
    ) -> Result<Edited, LibraryModelError> {
        let view = self.view();
        if !has_space(&view, id) || before.is_some_and(|before| !has_space(&view, before)) {
            return Err(LibraryModelError::UnknownSpace);
        }
        let outcome = self.edit(Op::SpaceReorder {
            id: id.to_owned(),
            before: before.map(str::to_owned),
        })?;
        Ok(Edited::of(outcome))
    }

    fn linked_names(&self) -> Vec<String> {
        self.devices
            .iter()
            .map(|device| device.name.clone())
            .collect()
    }

    fn tabs_in(&self, view: &Library, space: &str) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|tab| resolve(view, tab.space.as_deref()).as_deref() == Some(space))
            .map(|tab| tab.id.clone())
            .collect()
    }

    /// What deleting space `id` would do. `paired`: this device has a Mac.
    pub fn check_delete_space(
        &self,
        id: &str,
        paired: bool,
    ) -> Result<DeleteWarning, LibraryModelError> {
        let view = self.view();
        let space = view
            .spaces
            .iter()
            .find(|space| space.id == id)
            .ok_or(LibraryModelError::UnknownSpace)?;
        let careful = view.settings.careful_deletes;
        let items = space.essentials.len() + space.pinned.len();
        let tabs_here = self.tabs_in(&view, id).len();
        let refusal = if view.spaces.len() == 1 {
            Some(DeleteRefusal::LastSpace)
        } else if careful && (items > 0 || tabs_here > 0) {
            Some(DeleteRefusal::NotEmpty)
        } else {
            None
        };
        Ok(DeleteWarning {
            target: DeleteTarget::Space {
                id: space.id.clone(),
                name: space.name.clone(),
            },
            refusal,
            // A space goes from every device in both modes; the careful
            // mode only lets an empty one go.
            spreads: paired && !self.unlinked() && refusal.is_none(),
            careful_deletes: careful,
            devices: if paired {
                self.linked_names()
            } else {
                Vec::new()
            },
            items,
            tabs_here,
            restore_days: RESTORE_DAYS,
        })
    }

    /// Deletes space `id` on every device. This device's tabs in it close.
    pub fn delete_space(&mut self, id: &str) -> Result<Edited, LibraryModelError> {
        let warning = self.check_delete_space(id, false)?;
        match warning.refusal {
            Some(DeleteRefusal::LastSpace) => return Err(LibraryModelError::LastSpace),
            Some(DeleteRefusal::NotEmpty) => return Err(LibraryModelError::NotEmpty),
            None => {}
        }
        let closing = self.tabs_in(&self.view(), id);
        let outcome = self.edit(Op::SpaceDelete { id: id.to_owned() })?;
        let mut edited = Edited::of(outcome);
        if edited.changed {
            edited.effects = closing
                .into_iter()
                .map(|tab_id| TabEffect::Close { tab_id })
                .collect();
        }
        Ok(edited)
    }

    /// Keeps a page as an Essential or kept tab, in `space` or the current
    /// space, before `before` or last. With `tab`, that open tab becomes
    /// the item's tab. Returns the item's id (the one already kept when the
    /// list holds the address).
    pub fn add_item(
        &mut self,
        url: &str,
        title: &str,
        shelf: Shelf,
        space: Option<&str>,
        before: Option<&str>,
        tab: Option<&str>,
    ) -> Result<String, LibraryModelError> {
        if !web_page(url) {
            return Err(LibraryModelError::NotWebPage);
        }
        let view = self.view();
        let space = match space {
            Some(space) if has_space(&view, space) => space.to_owned(),
            Some(_) => return Err(LibraryModelError::UnknownSpace),
            None => {
                resolve(&view, self.current_space.as_deref()).ok_or(LibraryModelError::NoSpace)?
            }
        };
        if tab.is_some_and(|tab| !self.tabs.iter().any(|t| t.id == tab)) {
            return Err(LibraryModelError::UnknownTab);
        }
        self.edit(Op::ItemAdd {
            id: library::new_id(),
            space: space.clone(),
            section: shelf.section(),
            url: url.to_owned(),
            title: clean_title(title),
            before: before.map(str::to_owned),
            folder: None,
        })?;
        let view = self.view();
        let kept = view
            .spaces
            .iter()
            .find(|kept| kept.id == space)
            .and_then(|kept| {
                let list = if shelf == Shelf::Essentials {
                    &kept.essentials
                } else {
                    &kept.pinned
                };
                list.iter().find(|item| item.url == url)
            })
            .map(|item| item.id.clone())
            .ok_or(LibraryModelError::Refused)?;
        if let Some(tab) = tab.and_then(|tab| self.tabs.iter_mut().find(|t| t.id == tab)) {
            tab.item = Some(kept.clone());
            tab.space = Some(space);
        }
        Ok(kept)
    }

    pub fn move_item(
        &mut self,
        id: &str,
        space: &str,
        shelf: Shelf,
        before: Option<&str>,
    ) -> Result<Edited, LibraryModelError> {
        let view = self.view();
        let (from, _, _) = find_item(&view, id).ok_or(LibraryModelError::UnknownItem)?;
        if !has_space(&view, space) {
            return Err(LibraryModelError::UnknownSpace);
        }
        let outcome = self.edit(Op::ItemMove {
            id: id.to_owned(),
            space: space.to_owned(),
            section: shelf.section(),
            before: before.map(str::to_owned),
            expect_space: from.id.clone(),
        })?;
        Ok(Edited::of(outcome))
    }

    fn unbind(&mut self, item: &str) -> bool {
        let mut bound = false;
        for tab in &mut self.tabs {
            if tab.item.as_deref() == Some(item) {
                tab.item = None;
                bound = true;
            }
        }
        bound
    }

    /// Takes an item off its shelf and keeps it open, here and on the Mac:
    /// its tab stays as a plain tab, or a tab opens for it unloaded.
    pub fn unkeep_item(&mut self, id: &str) -> Result<Edited, LibraryModelError> {
        let view = self.view();
        let (space, _, item) = find_item(&view, id).ok_or(LibraryModelError::UnknownItem)?;
        let outcome = self.edit(Op::ItemMove {
            id: id.to_owned(),
            space: space.id.clone(),
            section: Section::Open,
            before: None,
            expect_space: space.id.clone(),
        })?;
        let mut edited = Edited::of(outcome);
        if edited.changed && !self.unbind(id) {
            edited.effects.push(TabEffect::Open {
                url: item.url.clone(),
                title: item.title.clone(),
                space: Some(space.id.clone()),
                item: None,
                activate: false,
            });
        }
        Ok(edited)
    }

    /// What removing item `id` would do.
    pub fn check_remove_item(
        &self,
        id: &str,
        paired: bool,
    ) -> Result<DeleteWarning, LibraryModelError> {
        let view = self.view();
        let (space, shelf, item) = find_item(&view, id).ok_or(LibraryModelError::UnknownItem)?;
        let careful = view.settings.careful_deletes;
        Ok(DeleteWarning {
            target: DeleteTarget::Item {
                id: item.id.clone(),
                title: item.title.clone(),
                url: item.url.clone(),
                shelf,
                space_id: space.id.clone(),
                space_name: space.name.clone(),
            },
            refusal: None,
            // In the careful mode it stays open as a tab elsewhere.
            spreads: paired && !self.unlinked() && !careful,
            careful_deletes: careful,
            devices: if paired {
                self.linked_names()
            } else {
                Vec::new()
            },
            items: 0,
            tabs_here: 0,
            restore_days: RESTORE_DAYS,
        })
    }

    /// Removes an Essential or kept tab on every device. Its tab here stays
    /// open as a plain tab.
    pub fn remove_item(&mut self, id: &str) -> Result<Edited, LibraryModelError> {
        let view = self.view();
        let (_, _, item) = find_item(&view, id).ok_or(LibraryModelError::UnknownItem)?;
        let outcome = self.edit(Op::ItemRemove {
            id: id.to_owned(),
            expect_url: item.url.clone(),
        })?;
        if outcome == Outcome::Applied {
            self.unbind(id);
        }
        Ok(Edited::of(outcome))
    }

    /// Opens an item: its tab when one is open, else a new tab bound to it.
    /// Shows the item's space.
    pub fn open_item(&mut self, id: &str) -> Result<Edited, LibraryModelError> {
        let view = self.view();
        let (space, _, item) = find_item(&view, id).ok_or(LibraryModelError::UnknownItem)?;
        self.current_space = Some(space.id.clone());
        let effect = match self.tabs.iter().find(|tab| tab.item.as_deref() == Some(id)) {
            Some(tab) => TabEffect::Activate {
                tab_id: tab.id.clone(),
            },
            None => TabEffect::Open {
                url: item.url.clone(),
                title: item.title.clone(),
                space: Some(space.id.clone()),
                item: Some(id.to_owned()),
                activate: true,
            },
        };
        Ok(Edited {
            changed: true,
            effects: vec![effect],
        })
    }

    /// Opens another device's tab here, in the current space.
    pub fn open_remote_tab(&self, url: &str, title: &str) -> Result<Edited, LibraryModelError> {
        if !web_page(url) {
            return Err(LibraryModelError::NotWebPage);
        }
        Ok(Edited {
            changed: false,
            effects: vec![TabEffect::Open {
                url: url.to_owned(),
                title: clean_title(title),
                space: self.current_space(),
                item: None,
                activate: true,
            }],
        })
    }

    pub fn set_careful_deletes(&mut self, careful: bool) -> Result<Edited, LibraryModelError> {
        let outcome = self.edit(Op::SetCarefulDeletes { careful })?;
        Ok(Edited::of(outcome))
    }

    pub fn restore_trash(&mut self, entry: i64) -> Result<Edited, LibraryModelError> {
        if !self.view().trash.iter().any(|kept| kept.id == entry) {
            return Err(LibraryModelError::UnknownItem);
        }
        let outcome = self.edit(Op::TrashRestore { entry })?;
        Ok(Edited::of(outcome))
    }

    /// Starts an exchange with the Mac `mac_id`: a copy of the library and
    /// the open tabs, sent only when the Mac does not have them yet.
    pub fn begin_exchange(&mut self, mac_id: &str) -> ExchangeTicket {
        self.linking = self.library.mac_id.is_none();
        let published = self.presence();
        let same_mac = self.library.mac_id.as_deref() == Some(mac_id);
        let presence =
            (!same_mac || self.published.as_ref() != Some(&published)).then(|| published.clone());
        let library = if self.library.mac_id.is_none() {
            self.linking_copy()
        } else {
            self.library.clone()
        };
        ExchangeTicket {
            library,
            presence,
            published,
            queued: self
                .library
                .queue
                .iter()
                .map(|queued| queued.id.clone())
                .collect(),
        }
    }

    /// What a device that never linked sends the first Mac it links with:
    /// every space it made, then every page it keeps, as new edits; the
    /// local space's pages go to the Mac's first space, as an addition to a
    /// space the Mac does not have does. Ids stay, so tabs keep their pages.
    fn linking_copy(&self) -> PhoneLibrary {
        let view = self.view();
        let spaces = view
            .spaces
            .iter()
            .filter(|space| space.id != LOCAL_SPACE_ID)
            .map(|space| Op::SpaceCreate {
                id: space.id.clone(),
                name: space.name.clone(),
                look: space.look.clone(),
                before: None,
            });
        let items = view.spaces.iter().flat_map(|space| {
            [
                (Section::Essentials, &space.essentials),
                (Section::Pinned, &space.pinned),
            ]
            .into_iter()
            .flat_map(move |(section, list)| {
                list.iter().map(move |item| Op::ItemAdd {
                    id: item.id.clone(),
                    space: space.id.clone(),
                    section,
                    url: item.url.clone(),
                    title: item.title.clone(),
                    before: None,
                    folder: item.folder.clone(),
                })
            })
        });
        PhoneLibrary {
            mac_id: None,
            version: None,
            confirmed: Library::default(),
            queue: spaces
                .chain(items)
                .map(|op| QueuedOp {
                    id: library::new_id(),
                    op,
                })
                .filter(QueuedOp::is_valid)
                .collect(),
        }
    }

    /// Takes what the exchange brought. Edits made here while it ran stay
    /// queued for the next one.
    pub fn finish_exchange(
        &mut self,
        ticket: ExchangeTicket,
        result: StateSync,
        now: i64,
    ) -> ExchangeOutcome {
        let (report, devices) = match result {
            StateSync::Unsupported => {
                self.end_linking();
                let changed = self.mac_supported != Some(false);
                self.mac_supported = Some(false);
                self.last_exchange_at = Some(now);
                // A device that never linked keeps its own spaces: a Mac
                // from before spaces has none to give it.
                if self.library.mac_id.is_some() {
                    if let Some(mac) = ticket.library.mac_id.as_deref() {
                        self.library.bind(mac);
                    }
                }
                self.settle();
                return ExchangeOutcome {
                    changed,
                    unsupported: true,
                    ..ExchangeOutcome::default()
                };
            }
            StateSync::Synced { report, devices } => (report, devices),
        };
        self.linking = false;
        let before = self.state();
        let mut library = ticket.library;
        // Edits made while the exchange ran, linking included, go with the
        // next one; an item the Mac reloaded is named by its new id.
        let made_meanwhile = self
            .library
            .queue
            .iter()
            .filter(|queued| !ticket.queued.contains(&queued.id))
            .cloned()
            .map(|mut queued| {
                queued.op.rebind(&report.rebound);
                queued
            });
        library.queue.extend(made_meanwhile);
        self.library = library;
        self.devices = devices;
        self.mac_supported = Some(true);
        self.last_exchange_at = Some(now);
        if ticket.presence.is_some() {
            self.published = Some(ticket.published);
        }

        // A tab of an item the Mac closed and kept stays that item's tab.
        for (old, new) in &report.rebound {
            for item in self
                .tabs
                .iter_mut()
                .map(|tab| &mut tab.item)
                .chain(self.pending.values_mut().map(|(_, item)| item))
                .chain(self.restoring.iter_mut().map(|place| &mut place.item))
                .filter(|item| item.as_deref() == Some(old.as_str()))
            {
                *item = Some(new.clone());
            }
        }
        let mut outcome = ExchangeOutcome::default();
        let mut reopened = 0;
        for removed in &report.removed {
            let bound = self.unbind(&removed.item.id);
            if !report.careful || bound {
                continue;
            }
            // Careful: what another device removed stays open here.
            let open_already = self
                .tabs
                .iter()
                .any(|tab| tab.url == removed.item.url && !tab.private);
            if !open_already {
                reopened += 1;
                outcome.effects.push(TabEffect::Open {
                    url: removed.item.url.clone(),
                    title: removed.item.title.clone(),
                    space: Some(removed.space.clone()),
                    item: None,
                    activate: false,
                });
            }
        }
        // A page the Mac did not keep stays here as a plain tab.
        for (queued, _) in &report.declined {
            if let Op::ItemAdd { id, .. } = &queued.op {
                self.unbind(id);
            }
        }
        self.settle();

        for space in &report.removed_spaces {
            outcome.notices.push(format!(
                "The space “{}” was deleted on another device.",
                space.name
            ));
        }
        let removed = report.removed.len();
        if removed > 0 {
            outcome.notices.push(if report.careful {
                format!(
                    "{} removed on another device; {} open here as tabs.",
                    plural(removed, "kept page was", "kept pages were"),
                    if reopened == 1 { "it stays" } else { "they stay" }
                )
            } else {
                format!(
                    "{} removed on another device. Restore within {RESTORE_DAYS} days from Recently removed.",
                    plural(removed, "kept page was", "kept pages were")
                )
            });
        }
        let conflicts = report
            .declined
            .iter()
            .filter(|(_, why)| *why == Outcome::Conflict)
            .count();
        let refused = report.declined.len() - conflicts;
        if conflicts > 0 {
            outcome.notices.push(format!(
                "{} not saved: changed on another device first.",
                plural(conflicts, "change was", "changes were")
            ));
        }
        if refused > 0 {
            outcome.notices.push(format!(
                "Your Mac did not take {}.",
                plural(refused, "change", "changes")
            ));
        }
        outcome.changed = before != self.state() || !outcome.effects.is_empty();
        outcome.resend = self.published.as_ref() != Some(&self.presence());
        outcome
    }

    /// Everything the chrome draws.
    pub fn state(&self) -> LibraryState {
        let view = self.view();
        let confirmed: HashSet<&str> = self
            .library
            .confirmed
            .spaces
            .iter()
            .flat_map(|space| space.essentials.iter().chain(&space.pinned))
            .map(|item| item.id.as_str())
            .collect();
        let mut tab_spaces = BTreeMap::new();
        let mut tab_items = BTreeMap::new();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for tab in &self.tabs {
            if let Some(space) = resolve(&view, tab.space.as_deref()) {
                *counts.entry(space.clone()).or_default() += 1;
                tab_spaces.insert(tab.id.clone(), space);
            }
            if let Some(item) = tab.item.as_deref() {
                if find_item(&view, item).is_some() {
                    tab_items.insert(tab.id.clone(), item.to_owned());
                }
            }
        }
        let mut trash: Vec<TrashView> = view.trash.iter().map(trash_view).collect();
        trash.sort_by_key(|entry| std::cmp::Reverse(entry.removed_at));
        LibraryState {
            spaces: view
                .spaces
                .iter()
                .map(|space| SpaceView {
                    id: space.id.clone(),
                    name: space.name.clone(),
                    look: space.look.clone(),
                    essentials: item_views(&space.essentials, &confirmed),
                    pinned: item_views(&space.pinned, &confirmed),
                    tab_count: counts.get(&space.id).copied().unwrap_or(0),
                })
                .collect(),
            current_space_id: resolve(&view, self.current_space.as_deref()),
            tab_spaces,
            tab_items,
            devices: self
                .devices
                .iter()
                .map(|device| DeviceTabs {
                    id: device.id.clone(),
                    name: device.name.clone(),
                    kind: device.kind.clone(),
                    last_seen: device.last_seen,
                    tabs: device
                        .tabs
                        .iter()
                        .map(|tab| RemoteTab {
                            url: tab.url.clone(),
                            title: tab.title.clone(),
                            space_id: tab.space.clone(),
                            active: tab.active,
                        })
                        .collect(),
                })
                .collect(),
            careful_deletes: view.settings.careful_deletes,
            trash,
            sync: LibrarySyncView {
                pending_edits: self.library.queue.len(),
                mac_supported: self.mac_supported,
                last_exchange_at: self.last_exchange_at,
                save_error: None,
                last_error: None,
            },
        }
    }
}

/// Whether `tab` shows an applet, which belongs to no space.
fn is_applet(tab: &TabRef<'_>) -> bool {
    crate::applet::is_applet_url(tab.url)
}

#[cfg(test)]
mod tests;
