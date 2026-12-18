//! What linked devices share of the browser's spaces, read and changed
//! through the shell. The sync hub (`zephium-sync`) decides what a device's
//! edit does; the shell applies the result to its live state like any other
//! change, so it shows at once and the next save keeps it.
//!
//! Only one profile is shared: the oldest persistent one, the profile
//! history sync uses too. Private windows and other profiles are never read
//! or changed.

use super::*;
use std::sync::mpsc::SyncSender;
use zephium_core::spaces::SpaceLook;

/// Tab places a linked device never fills: the browser holds at most
/// `MAX_SESSION_ITEMS` in all profiles, and the last of them stay the
/// owner's, so no device can leave him unable to open a tab.
pub const SYNC_TAB_HEADROOM: usize = 64;

/// Where a tab sits in a space, as linked devices share it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncSection {
    Essentials,
    Pinned,
    /// The space's open tabs (Today).
    Open,
}

/// One web tab of the shared profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncTab {
    pub id: ItemId,
    pub url: String,
    pub title: String,
    /// The name of the pinned folder it sits in.
    pub folder: Option<String>,
    /// In front in the focused window.
    pub active: bool,
    /// Shown in a window: in front or in a split.
    pub shown: bool,
}

/// One space of the shared profile with its tabs in sidebar order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncSpace {
    pub id: SpaceId,
    pub name: String,
    pub look: SpaceLook,
    pub essentials: Vec<SyncTab>,
    pub pinned: Vec<SyncTab>,
    pub open: Vec<SyncTab>,
    /// A window shows this space now.
    pub shown: bool,
    /// A window other than the focused one shows it.
    pub shown_elsewhere: bool,
}

/// The shared profile's spaces, read in one turn of the shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncLibrarySnapshot {
    pub profile: ProfileId,
    pub spaces: Vec<SyncSpace>,
}

/// One change to the shared profile. The shell checks each against its
/// state and applies what still fits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncLibraryEdit {
    CreateSpace {
        id: SpaceId,
        name: String,
        look: SpaceLook,
    },
    UpdateSpace {
        id: SpaceId,
        name: String,
        look: SpaceLook,
    },
    /// The shared profile's spaces in this order.
    OrderSpaces(Vec<SpaceId>),
    /// Deletes the space with every tab in it, as the person deleting it
    /// here would.
    DeleteSpace(SpaceId),
    /// A new unloaded tab, before `before` or last; with a `folder`, last
    /// in the folder of that name, made when the section has none.
    AddTab {
        id: ItemId,
        space: SpaceId,
        section: SyncSection,
        url: String,
        title: String,
        before: Option<ItemId>,
        folder: Option<String>,
    },
    MoveTab {
        id: ItemId,
        space: SpaceId,
        section: SyncSection,
        before: Option<ItemId>,
    },
    /// Closes a tab for good, an Essential or a pinned tab too.
    RemoveTab(ItemId),
}

/// Decides the edits for the snapshot it is given, inside the shell's turn,
/// so nothing changes between the read and the change.
pub type SyncLibraryDecider = dyn Fn(&SyncLibrarySnapshot) -> Vec<SyncLibraryEdit> + Send + Sync;

/// What the shell did with the decided edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncLibraryApplied {
    pub applied: usize,
    pub failed: usize,
}

/// What the person removed here from the shared spaces, as the shell saw it
/// go. A device's own edits are not told: the hub keeps their record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncLibraryLoss {
    /// A space deleted, with its Essentials, kept tabs and open tabs as they
    /// were just before.
    Space(SyncSpace),
    /// An Essential or kept tab gone for good.
    Tab {
        space: SpaceId,
        space_name: String,
        section: SyncSection,
        tab: SyncTab,
    },
    /// An Essential or kept tab that became an open tab: still open here,
    /// no longer kept on any device. `before` is the tab it stood before.
    Unkept {
        space: SpaceId,
        space_name: String,
        section: SyncSection,
        before: Option<ItemId>,
        tab: SyncTab,
    },
}

/// Told, in the shell's turn, what each change removed from the shared
/// spaces; it must not block.
pub type SyncLibraryWatcher = dyn Fn(Vec<SyncLibraryLoss>) + Send + Sync;

/// A request from the sync hub. `Read` and `Apply` answer `None` while the
/// shell has no shared profile to offer (starting, or none).
#[derive(Clone)]
pub enum SyncLibraryRequest {
    Read {
        reply: SyncSender<Option<SyncLibrarySnapshot>>,
    },
    Apply {
        decide: Arc<SyncLibraryDecider>,
        reply: SyncSender<Option<SyncLibraryApplied>>,
    },
    /// From now on, tell `watcher` what the person removes from the shared
    /// spaces here.
    Watch { watcher: Arc<SyncLibraryWatcher> },
}

impl std::fmt::Debug for SyncLibraryRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Read { .. } => "SyncLibraryRequest::Read",
            Self::Apply { .. } => "SyncLibraryRequest::Apply",
            Self::Watch { .. } => "SyncLibraryRequest::Watch",
        })
    }
}

/// The shell's watch on the shared spaces: what they held at the last
/// commit, so the next one can tell what went.
#[derive(Default)]
pub(super) struct SyncWatch {
    watcher: Option<Arc<SyncLibraryWatcher>>,
    seen: Option<SyncLibrarySnapshot>,
    /// Set while a device's edits apply.
    quiet: bool,
    /// A space being deleted here, told whole before its tabs close.
    going: Option<SpaceId>,
}

fn loss_space(loss: &SyncLibraryLoss) -> SpaceId {
    match loss {
        SyncLibraryLoss::Space(space) => space.id,
        SyncLibraryLoss::Tab { space, .. } | SyncLibraryLoss::Unkept { space, .. } => *space,
    }
}

/// What went from `before` to `after` by the person's doing: deleted spaces,
/// Essentials and kept tabs closed for good, and ones that became open tabs.
/// Closing an Essential only unloads it, under a new id at the same place:
/// that is not a loss.
pub fn sync_library_losses(
    before: &SyncLibrarySnapshot,
    after: &SyncLibrarySnapshot,
) -> Vec<SyncLibraryLoss> {
    if before.profile != after.profile {
        return Vec::new();
    }
    let mut now: std::collections::HashMap<ItemId, SyncSection> = std::collections::HashMap::new();
    for space in &after.spaces {
        for (section, list) in sections(space) {
            now.extend(list.iter().map(|tab| (tab.id, section)));
        }
    }
    let had: std::collections::HashSet<ItemId> = before
        .spaces
        .iter()
        .flat_map(|space| sections(space).into_iter().flat_map(|(_, list)| list))
        .map(|tab| tab.id)
        .collect();
    let mut lost = Vec::new();
    for space in &before.spaces {
        let Some(kept) = after.spaces.iter().find(|held| held.id == space.id) else {
            lost.push(SyncLibraryLoss::Space(space.clone()));
            continue;
        };
        for (section, list) in [
            (SyncSection::Essentials, &space.essentials),
            (SyncSection::Pinned, &space.pinned),
        ] {
            for (at, tab) in list.iter().enumerate() {
                match now.get(&tab.id) {
                    Some(SyncSection::Open) => lost.push(SyncLibraryLoss::Unkept {
                        space: space.id,
                        space_name: space.name.clone(),
                        section,
                        before: list.get(at + 1).map(|next| next.id),
                        tab: tab.clone(),
                    }),
                    Some(_) => {}
                    None => {
                        let reloaded = sections(kept).into_iter().any(|(held, list)| {
                            held == section
                                && list
                                    .iter()
                                    .any(|new| new.url == tab.url && !had.contains(&new.id))
                        });
                        if !reloaded {
                            lost.push(SyncLibraryLoss::Tab {
                                space: space.id,
                                space_name: space.name.clone(),
                                section,
                                tab: tab.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    lost
}

fn sections(space: &SyncSpace) -> [(SyncSection, &Vec<SyncTab>); 3] {
    [
        (SyncSection::Essentials, &space.essentials),
        (SyncSection::Pinned, &space.pinned),
        (SyncSection::Open, &space.open),
    ]
}

fn placement(space: SpaceId, section: SyncSection) -> Placement {
    match section {
        SyncSection::Essentials => Placement::Favorites { space },
        SyncSection::Pinned => Placement::Space {
            space,
            section: SpaceSection::Pinned,
        },
        SyncSection::Open => Placement::Space {
            space,
            section: SpaceSection::Today,
        },
    }
}

impl Shell {
    pub(super) fn sync_library(&mut self, request: SyncLibraryRequest) {
        match request {
            SyncLibraryRequest::Read { reply } => {
                let _ = reply.send(self.sync_library_snapshot());
            }
            SyncLibraryRequest::Apply { decide, reply } => {
                // The hub keeps the record of what a device removes.
                self.sync_watch.quiet = true;
                let applied = self.sync_library_snapshot().map(|snapshot| {
                    let edits = decide(&snapshot);
                    self.apply_sync_edits(snapshot.profile, edits)
                });
                self.sync_watch.quiet = false;
                let _ = reply.send(applied);
            }
            SyncLibraryRequest::Watch { watcher } => {
                self.sync_watch.watcher = Some(watcher);
                self.sync_watch.seen = self.sync_library_snapshot();
            }
        }
    }

    /// At each commit, once something watches: tells it what the person
    /// removed from the shared spaces since the last commit.
    pub(super) fn watch_sync_library(&mut self) {
        let Some(watcher) = self.sync_watch.watcher.clone() else {
            return;
        };
        let now = self.sync_library_snapshot();
        let seen = std::mem::replace(&mut self.sync_watch.seen, now);
        if self.sync_watch.quiet {
            return;
        }
        let (Some(before), Some(after)) = (seen, self.sync_watch.seen.as_ref()) else {
            return;
        };
        let mut lost = sync_library_losses(&before, after);
        if let Some(going) = self.sync_watch.going {
            lost.retain(|loss| loss_space(loss) != going);
            if after.spaces.iter().all(|space| space.id != going) {
                self.sync_watch.going = None;
            }
        }
        if !lost.is_empty() {
            watcher(lost);
        }
    }

    /// Just before space `id` is deleted here: tells the watcher of the
    /// space with all it holds, then nothing more of it as its tabs close.
    pub(super) fn watch_space_delete(&mut self, id: SpaceId) {
        if self.sync_watch.watcher.is_none() || self.sync_watch.quiet {
            return;
        }
        self.watch_sync_library();
        let space = self
            .sync_watch
            .seen
            .as_ref()
            .and_then(|seen| seen.spaces.iter().find(|space| space.id == id))
            .cloned();
        if let (Some(space), Some(watcher)) = (space, self.sync_watch.watcher.clone()) {
            self.sync_watch.going = Some(id);
            watcher(vec![SyncLibraryLoss::Space(space)]);
        }
    }

    /// Whether a tab at `placement` is kept as an Essential is: a kept tab of
    /// a shared space, once the hub watches them. Closing it here only
    /// unloads it, so a close never takes it from every linked device.
    pub(super) fn sync_keeps(&self, placement: Placement) -> bool {
        let Placement::Space {
            space,
            section: SpaceSection::Pinned,
        } = placement
        else {
            return false;
        };
        self.sync_watch.watcher.is_some()
            && self
                .spaces
                .get(space)
                .is_some_and(|held| Some(held.profile) == self.synced_profile())
    }

    /// The oldest persistent profile, as history sync picks it.
    fn synced_profile(&self) -> Option<ProfileId> {
        self.profiles
            .iter()
            .filter(|profile| {
                profile.kind != ProfileKind::Incognito
                    && !self.profile_deletion_quarantines(profile.id)
            })
            .map(|profile| profile.id)
            .min()
    }

    pub(super) fn sync_library_snapshot(&self) -> Option<SyncLibrarySnapshot> {
        if !self.bootstrapped {
            return None;
        }
        let profile = self.synced_profile()?;
        let focused = self.windows.focused().map(|window| window.id);
        let front = self.windows.focused().and_then(|window| window.active);
        let shown_tab = |id: ItemId| {
            self.windows.iter().any(|window| {
                window.active == Some(id)
                    || window.splits.as_ref().is_some_and(|tree| tree.contains(id))
            })
        };
        let tabs = |placement: Placement| {
            let mut found = Vec::new();
            let mut pending: Vec<(ItemId, Option<String>)> = self
                .items
                .roots(placement)
                .iter()
                .rev()
                .map(|id| (*id, None))
                .collect();
            while let Some((id, folder)) = pending.pop() {
                let Some(item) = self.items.get(id) else {
                    continue;
                };
                match &item.kind {
                    ItemKind::Folder { name } => pending.extend(
                        self.items
                            .children(id)
                            .iter()
                            .rev()
                            .map(|child| (*child, Some(name.clone()))),
                    ),
                    ItemKind::Tab(tab) => {
                        let Some(url) = tab
                            .url
                            .as_ref()
                            .filter(|_| tab.content == zephium_core::item::TabContent::Web)
                        else {
                            continue;
                        };
                        found.push(SyncTab {
                            id,
                            url: url.to_string(),
                            title: tab.title.clone(),
                            folder,
                            active: front == Some(id),
                            shown: shown_tab(id),
                        });
                    }
                }
            }
            found
        };
        let spaces = self
            .spaces
            .of(profile)
            .into_iter()
            .filter_map(|id| self.spaces.get(id))
            .map(|space| {
                let showing = |window: &zephium_core::windows::Window| window.space == space.id;
                SyncSpace {
                    id: space.id,
                    name: space.name.clone(),
                    look: space.look.clone(),
                    essentials: tabs(placement(space.id, SyncSection::Essentials)),
                    pinned: tabs(placement(space.id, SyncSection::Pinned)),
                    open: tabs(placement(space.id, SyncSection::Open)),
                    shown: self.windows.iter().any(showing),
                    shown_elsewhere: self
                        .windows
                        .iter()
                        .any(|window| showing(window) && Some(window.id) != focused),
                }
            })
            .collect();
        Some(SyncLibrarySnapshot { profile, spaces })
    }

    fn apply_sync_edits(
        &mut self,
        profile: ProfileId,
        edits: Vec<SyncLibraryEdit>,
    ) -> SyncLibraryApplied {
        let mut done = SyncLibraryApplied::default();
        for edit in edits {
            if self.apply_sync_edit(profile, edit) {
                done.applied += 1;
            } else {
                done.failed += 1;
            }
        }
        if done.applied > 0 {
            let _ = self.commit(Vec::new());
        }
        done
    }

    /// Items the browser holds now, in every profile, folders and mini
    /// windows too.
    pub(super) fn held_items(&self) -> usize {
        let mut pending: Vec<ItemId> = Vec::new();
        for space in self.spaces.iter().map(|space| space.id) {
            for section in [
                SyncSection::Essentials,
                SyncSection::Pinned,
                SyncSection::Open,
            ] {
                pending.extend_from_slice(self.items.roots(placement(space, section)));
            }
        }
        for profile in self.profiles.iter() {
            pending.extend_from_slice(self.items.roots(Placement::Mini {
                profile: profile.id,
            }));
        }
        let mut count = 0;
        while let Some(id) = pending.pop() {
            count += 1;
            pending.extend_from_slice(self.items.children(id));
        }
        count
    }

    /// Moves new root tab `id` last into the folder named `name` among
    /// `placement`'s roots, made there when there is none. False, and the
    /// tab gone again, when the folder cannot hold it.
    fn move_into_folder(&mut self, id: ItemId, placement: Placement, name: &str) -> bool {
        let found = self.items.roots(placement).iter().copied().find(|root| {
            self.items.get(*root).is_some_and(
                |item| matches!(&item.kind, ItemKind::Folder { name: held } if held == name),
            )
        });
        let folder = match found {
            Some(folder) => folder,
            None => {
                let folder = ItemId::generate();
                let made = self.items.insert(zephium_core::item::Item {
                    id: folder,
                    parent: None,
                    placement,
                    kind: ItemKind::Folder {
                        name: name.to_owned(),
                    },
                });
                if !made {
                    let _ = self.items.remove(id);
                    return false;
                }
                folder
            }
        };
        // Items has no way to move a tab into a folder: the new, unloaded tab
        // is taken out and put back as the folder's last child.
        let Some(mut tab) = self.items.get(id).cloned() else {
            return false;
        };
        let _ = self.items.remove(id);
        tab.parent = Some(folder);
        if self.items.insert(tab) {
            return true;
        }
        if found.is_none() {
            let _ = self.items.remove(folder);
        }
        false
    }

    fn synced_space(&self, profile: ProfileId, space: SpaceId) -> bool {
        self.spaces
            .get(space)
            .is_some_and(|candidate| candidate.profile == profile)
    }

    /// The space of a tab of the shared profile, outside any folder's
    /// ownership checks: Essentials, pinned or open.
    fn synced_tab_space(&self, profile: ProfileId, id: ItemId) -> Option<SpaceId> {
        let item = self.items.get(id).filter(|item| item.tab().is_some())?;
        let space = match item.placement {
            Placement::Favorites { space } | Placement::Space { space, .. } => space,
            Placement::Mini { .. } => return None,
        };
        self.synced_space(profile, space).then_some(space)
    }

    fn apply_sync_edit(&mut self, profile: ProfileId, edit: SyncLibraryEdit) -> bool {
        match edit {
            SyncLibraryEdit::CreateSpace { id, name, look } => {
                self.spaces.create(id, profile, &name, look)
            }
            SyncLibraryEdit::UpdateSpace { id, name, look } => {
                self.synced_space(profile, id)
                    && (self.spaces.update(id, &name, look.clone())
                        || self.spaces.get(id).is_some_and(|space| {
                            Some(space.name.as_str())
                                == zephium_core::spaces::space_name(&name).as_deref()
                                && space.look == look
                        }))
            }
            SyncLibraryEdit::OrderSpaces(order) => {
                if !order.iter().all(|id| self.synced_space(profile, *id)) {
                    return false;
                }
                for id in order {
                    self.spaces.reorder(id, None);
                }
                true
            }
            SyncLibraryEdit::DeleteSpace(id) => {
                if !self.synced_space(profile, id) {
                    return false;
                }
                let focused = self.windows.focused().map(|window| window.id);
                if self
                    .windows
                    .iter()
                    .any(|window| window.space == id && Some(window.id) != focused)
                {
                    return false;
                }
                let current = self
                    .windows
                    .focused()
                    .map(|window| window.space)
                    .or_else(|| {
                        self.spaces
                            .of(profile)
                            .into_iter()
                            .find(|space| *space != id)
                    });
                let Some(current) = current else {
                    return false;
                };
                self.delete_space(profile, current, id).outcome != OperationOutcome::Rejected
            }
            SyncLibraryEdit::AddTab {
                id,
                space,
                section,
                url,
                title,
                before,
                folder,
            } => {
                let Ok(url) = url::Url::parse(&url) else {
                    return false;
                };
                if !self.synced_space(profile, space)
                    || self.held_items() + SYNC_TAB_HEADROOM
                        >= zephium_core::session::MAX_SESSION_ITEMS
                {
                    return false;
                }
                let placement = placement(space, section);
                if !self.items.insert_unloaded_tab(id, placement, url, &title) {
                    return false;
                }
                if let Some(name) = folder {
                    return self.move_into_folder(id, placement, &name);
                }
                if before.is_some() {
                    self.items.move_tab_to_root(id, placement, before);
                }
                true
            }
            SyncLibraryEdit::MoveTab {
                id,
                space,
                section,
                before,
            } => {
                if self.synced_tab_space(profile, id).is_none()
                    || !self.synced_space(profile, space)
                {
                    return false;
                }
                // A tab a window shows stays in that window's space.
                if self.windows.iter().any(|window| {
                    window.space != space
                        && (window.active == Some(id)
                            || window.splits.as_ref().is_some_and(|tree| tree.contains(id)))
                }) {
                    return false;
                }
                let placement = placement(space, section);
                self.items.move_tab_to_root(id, placement, before)
                    || self.items.move_tab_to_root(id, placement, None)
            }
            SyncLibraryEdit::RemoveTab(id) => {
                let Some(space) = self.synced_tab_space(profile, id) else {
                    return false;
                };
                // A kept tab is only unloaded by a close; as an open tab it
                // closes for good, into recently closed when it was in front.
                let open = placement(space, SyncSection::Open);
                if self
                    .items
                    .get(id)
                    .is_some_and(|item| item.placement != open)
                {
                    self.items.move_tab_to_root(id, open, None);
                }
                self.close_in_any_space(id);
                self.items.get(id).is_none()
            }
        }
    }
}
