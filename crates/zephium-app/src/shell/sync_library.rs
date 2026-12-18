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
    /// A new unloaded tab, before `before` or last.
    AddTab {
        id: ItemId,
        space: SpaceId,
        section: SyncSection,
        url: String,
        title: String,
        before: Option<ItemId>,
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

/// A request from the sync hub. Each answers `None` while the shell has no
/// shared profile to offer (starting, or none).
#[derive(Clone)]
pub enum SyncLibraryRequest {
    Read {
        reply: SyncSender<Option<SyncLibrarySnapshot>>,
    },
    Apply {
        decide: Arc<SyncLibraryDecider>,
        reply: SyncSender<Option<SyncLibraryApplied>>,
    },
}

impl std::fmt::Debug for SyncLibraryRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Read { .. } => "SyncLibraryRequest::Read",
            Self::Apply { .. } => "SyncLibraryRequest::Apply",
        })
    }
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
                let applied = self.sync_library_snapshot().map(|snapshot| {
                    let edits = decide(&snapshot);
                    self.apply_sync_edits(snapshot.profile, edits)
                });
                let _ = reply.send(applied);
            }
        }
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
