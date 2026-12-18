//! The library's half of a sync run, and the one place the app layer holds
//! the library: [`LibraryService`].
//!
//! A run is the history sync ([`crate::backend::Backend::sync`]) and then
//! one library and presence exchange ([`LibraryService::sync`]); a run
//! that only a change started ([`crate::schedule::Scope::State`]) skips the
//! history. The exchange holds the model's lock only to start and to finish,
//! so the chrome stays live while the Mac answers.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use zephium_sync::client::{self, PairingLink, StateSync, SyncError, SyncReport};
use zephium_sync::library::PhoneLibrary;
use zephium_sync::presence::Presence;

use crate::library_contract::{LibraryCommand, LibraryReply, LibraryState};
use crate::library_model::{
    Edited, ExchangeOutcome, LibraryModel, LibraryModelError, TabEffect, TabRef, TabsChange,
};
use crate::library_store;

/// One library and presence exchange with a Mac.
pub trait StateExchange {
    /// The Mac this exchange talks to.
    fn mac_id(&self) -> &str;
    /// Sends `library`'s queued edits and `presence`, and merges the
    /// answer into `library`.
    fn exchange(
        &mut self,
        library: &mut PhoneLibrary,
        presence: Option<Presence>,
        kind: Option<&str>,
    ) -> Result<StateSync, SyncError>;
}

/// The real exchange, over the pairing's tailnet path.
pub struct LinkExchange<'a> {
    pub link: &'a PairingLink,
}

impl StateExchange for LinkExchange<'_> {
    fn mac_id(&self) -> &str {
        &self.link.mac_id
    }

    fn exchange(
        &mut self,
        library: &mut PhoneLibrary,
        presence: Option<Presence>,
        kind: Option<&str>,
    ) -> Result<StateSync, SyncError> {
        client::sync_state(self.link, library, presence, kind)
    }
}

/// Whether the library exchange is worth trying after the history sync
/// ended so: not when the Mac cannot be reached or will not take this
/// device.
pub fn after_history(history: &Result<SyncReport, SyncError>) -> bool {
    !matches!(
        history,
        Err(SyncError::Unreachable
            | SyncError::Unauthorized
            | SyncError::NotApproved { .. }
            | SyncError::MacSyncOff
            | SyncError::WrongMac)
    )
}

/// What the app layer does after a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handled {
    /// What the chrome gets back.
    pub reply: LibraryReply,
    /// Apply these to the tab list, in order, then hand each new tab to
    /// [`LibraryService::place_tab`] and the list to
    /// [`LibraryService::sync_tabs`].
    pub effects: Vec<TabEffect>,
    /// The library changed: emit [`crate::library_contract::LIBRARY_EVENT`].
    pub changed: bool,
    /// An edit waits for the Mac, or this device's open tabs changed: tell
    /// the schedule ([`crate::schedule::Schedule::changed`]).
    pub sync_soon: bool,
}

struct Inner {
    model: LibraryModel,
    save_error: Option<String>,
    exchange_error: Option<String>,
}

/// The library as the app holds it: the model behind a lock, saved to
/// `library.json` after each change that file keeps.
pub struct LibraryService {
    dir: Option<PathBuf>,
    inner: Mutex<Inner>,
    /// One exchange at a time.
    exchanging: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl LibraryService {
    /// Loads `library.json` from `dir` (an empty library when it is
    /// missing or unreadable).
    pub fn open(dir: &Path) -> Self {
        let (saved, _) = library_store::load(dir);
        Self::with_model(LibraryModel::from_saved(saved), Some(dir.to_owned()))
    }

    /// A service over `model`; with no `dir` nothing is written (tests,
    /// the fake).
    pub fn with_model(model: LibraryModel, dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            inner: Mutex::new(Inner {
                model,
                save_error: None,
                exchange_error: None,
            }),
            exchanging: Mutex::new(()),
        }
    }

    fn save(&self, inner: &mut Inner) {
        let Some(dir) = &self.dir else {
            return;
        };
        inner.save_error = library_store::save(dir, &inner.model.to_saved())
            .err()
            .map(|error| format!("spaces could not be saved on this device: {error}"));
    }

    pub fn state(&self) -> LibraryState {
        let inner = lock(&self.inner);
        let mut state = inner.model.state();
        state.sync.save_error.clone_from(&inner.save_error);
        state.sync.last_error.clone_from(&inner.exchange_error);
        state
    }

    /// Shows the space of the tab in front when it is in another space
    /// ([`LibraryModel::follow_active`]); true when the space changed.
    pub fn follow_active(&self) -> bool {
        let mut inner = lock(&self.inner);
        let moved = inner.model.follow_active();
        if moved {
            self.save(&mut inner);
        }
        moved
    }

    /// This device's tabs in space `space`, in the tab list's order.
    pub fn tabs_in_space(&self, space: &str) -> Vec<String> {
        lock(&self.inner).model.tabs_in_space(space)
    }

    /// The space tab `tab_id` shows in.
    pub fn space_of(&self, tab_id: &str) -> Option<String> {
        lock(&self.inner).model.space_of(tab_id)
    }

    /// The tabs restored at launch, once, before any [`Self::sync_tabs`].
    pub fn restore_tabs(&self, tabs: &[TabRef<'_>], active: Option<&str>) -> TabsChange {
        let mut inner = lock(&self.inner);
        let change = inner.model.restore_tabs(tabs, active);
        self.save(&mut inner);
        change
    }

    /// The app's tab list after any change to it. When
    /// [`TabsChange::presence`] is set, tell the schedule.
    pub fn sync_tabs(&self, tabs: &[TabRef<'_>], active: Option<&str>) -> TabsChange {
        let mut inner = lock(&self.inner);
        let change = inner.model.sync_tabs(tabs, active);
        if change.placement {
            self.save(&mut inner);
        }
        change
    }

    /// The space and item of a tab opened for a [`TabEffect::Open`].
    pub fn place_tab(&self, tab_id: &str, space: Option<String>, item: Option<String>) {
        let mut inner = lock(&self.inner);
        inner.model.place_tab(tab_id, space, item);
    }

    /// The space a new tab opened by the person goes to.
    pub fn current_space(&self) -> Option<String> {
        lock(&self.inner).model.current_space()
    }

    /// Runs one chrome command. `paired`: this device has a Mac.
    pub fn handle(
        &self,
        command: LibraryCommand,
        paired: bool,
    ) -> Result<Handled, LibraryModelError> {
        let mut inner = lock(&self.inner);
        let model = &mut inner.model;
        let queued = model.phone_library().queue.len();
        let presence = model.presence();
        let done = |edited: Edited| (LibraryReply::from_edit(&edited), edited);
        let (reply, edited) = match command {
            LibraryCommand::State => {
                drop(inner);
                return Ok(Handled {
                    reply: LibraryReply::State {
                        state: self.state(),
                    },
                    effects: Vec::new(),
                    changed: false,
                    sync_soon: false,
                });
            }
            LibraryCommand::SelectSpace { id } => done(model.select_space(&id)?),
            LibraryCommand::CreateSpace { name, look } => {
                let id = model.create_space(&name, look)?;
                (LibraryReply::Created { id }, Edited::changed())
            }
            LibraryCommand::RenameSpace { id, name } => done(model.rename_space(&id, &name)?),
            LibraryCommand::SetSpaceLook { id, look } => done(model.set_space_look(&id, look)?),
            LibraryCommand::ReorderSpace { id, before } => {
                done(model.reorder_space(&id, before.as_deref())?)
            }
            LibraryCommand::CheckDeleteSpace { id } => (
                LibraryReply::Warning {
                    warning: model.check_delete_space(&id, paired)?,
                },
                Edited::default(),
            ),
            LibraryCommand::DeleteSpace { id } => done(model.delete_space(&id)?),
            LibraryCommand::AddItem {
                url,
                title,
                shelf,
                space_id,
                before,
                tab_id,
            } => {
                let id = model.add_item(
                    &url,
                    &title,
                    shelf,
                    space_id.as_deref(),
                    before.as_deref(),
                    tab_id.as_deref(),
                )?;
                (LibraryReply::Created { id }, Edited::changed())
            }
            LibraryCommand::MoveItem {
                id,
                space_id,
                shelf,
                before,
            } => done(model.move_item(&id, &space_id, shelf, before.as_deref())?),
            LibraryCommand::UnkeepItem { id } => done(model.unkeep_item(&id)?),
            LibraryCommand::CheckRemoveItem { id } => (
                LibraryReply::Warning {
                    warning: model.check_remove_item(&id, paired)?,
                },
                Edited::default(),
            ),
            LibraryCommand::RemoveItem { id } => done(model.remove_item(&id)?),
            LibraryCommand::OpenItem { id } => done(model.open_item(&id)?),
            LibraryCommand::MoveTab { tab_id, space_id } => {
                done(model.move_tab(&tab_id, &space_id)?)
            }
            LibraryCommand::OpenRemoteTab { url, title } => {
                done(model.open_remote_tab(&url, &title)?)
            }
            LibraryCommand::SetCarefulDeletes { careful } => {
                done(model.set_careful_deletes(careful)?)
            }
            LibraryCommand::RestoreTrash { entry } => done(model.restore_trash(entry)?),
        };
        let sync_soon =
            inner.model.phone_library().queue.len() != queued || inner.model.presence() != presence;
        if edited.changed {
            self.save(&mut inner);
        }
        Ok(Handled {
            reply,
            effects: edited.effects,
            changed: edited.changed,
            sync_soon,
        })
    }

    /// One library and presence exchange; call it after the history sync
    /// ([`after_history`]). `kind` is "iPhone" or "iPad"; `now` is Unix
    /// seconds. Apply the outcome's effects as for [`Self::handle`].
    pub fn sync(
        &self,
        exchange: &mut dyn StateExchange,
        kind: Option<&str>,
        now: i64,
    ) -> Result<ExchangeOutcome, SyncError> {
        let _one = lock(&self.exchanging);
        let mut ticket = lock(&self.inner).model.begin_exchange(exchange.mac_id());
        let presence = ticket.presence();
        let result = match exchange.exchange(ticket.library_mut(), presence, kind) {
            Ok(result) => result,
            Err(error) => {
                let mut inner = lock(&self.inner);
                inner.model.abandon_exchange();
                inner.exchange_error = Some(error.to_string());
                return Err(error);
            }
        };
        let mut inner = lock(&self.inner);
        inner.exchange_error = None;
        let outcome = inner.model.finish_exchange(ticket, result, now);
        self.save(&mut inner);
        Ok(outcome)
    }
}

impl Edited {
    fn changed() -> Self {
        Self {
            changed: true,
            effects: Vec::new(),
        }
    }
}

impl LibraryReply {
    fn from_edit(edited: &Edited) -> Self {
        if edited.changed || !edited.effects.is_empty() {
            Self::Done
        } else {
            Self::Unchanged
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_contract::Shelf;
    use crate::library_fake::FakeMac;

    const NOW: i64 = 1_800_000_000;

    fn tabs<'a>(list: &'a [(&'a str, &'a str)]) -> Vec<TabRef<'a>> {
        list.iter()
            .map(|(id, url)| TabRef {
                id,
                url,
                title: "T",
                private: false,
            })
            .collect()
    }

    #[test]
    fn the_history_result_decides_whether_the_library_goes_next() {
        let cases = [
            (Err(SyncError::Unreachable), false),
            (Err(SyncError::Unauthorized), false),
            (Err(SyncError::MacSyncOff), false),
            (Err(SyncError::Store), true),
            (Ok(SyncReport::default()), true),
        ];
        for (history, runs) in cases {
            assert_eq!(after_history(&history), runs, "{history:?}");
        }
    }

    #[test]
    fn a_service_saves_edits_and_a_new_service_reads_them_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut mac = FakeMac::sample();
        let service = LibraryService::open(dir.path());
        service.restore_tabs(&tabs(&[("t1", "https://a.test/")]), Some("t1"));
        service.sync(&mut mac, Some("iPhone"), NOW).unwrap();
        let handled = service
            .handle(
                LibraryCommand::AddItem {
                    url: "https://new.test/".into(),
                    title: "New".into(),
                    shelf: Shelf::Essentials,
                    space_id: None,
                    before: None,
                    tab_id: Some("t1".into()),
                },
                true,
            )
            .unwrap();
        assert!(handled.changed && handled.sync_soon);
        let LibraryReply::Created { id } = handled.reply else {
            panic!("an item was made");
        };

        let again = LibraryService::open(dir.path());
        again.restore_tabs(&tabs(&[("t7", "https://a.test/")]), Some("t7"));
        let state = again.state();
        assert_eq!(state.sync.pending_edits, 1, "the edit waits for the Mac");
        assert_eq!(
            state.tab_items.get("t7"),
            Some(&id),
            "the tab kept its item"
        );
        assert_eq!(state.devices.len(), 2, "the Mac and the iPad");
        assert_eq!(state.sync.save_error, None);
    }

    #[test]
    fn an_exchange_that_fails_changes_nothing_and_an_edit_meanwhile_stays_queued() {
        let mut mac = FakeMac::sample();
        let service = LibraryService::with_model(LibraryModel::default(), None);
        service.sync(&mut mac, None, NOW).unwrap();
        let before = service.state();
        mac.offline = true;
        assert!(matches!(
            service.sync(&mut mac, None, NOW + 1),
            Err(SyncError::Unreachable)
        ));
        // Nothing changed but the reason, which Settings shows.
        let mut failed = before.clone();
        failed.sync.last_error = Some(SyncError::Unreachable.to_string());
        assert_eq!(service.state(), failed);
        mac.offline = false;
        service
            .handle(
                LibraryCommand::CreateSpace {
                    name: "Trips".into(),
                    look: Default::default(),
                },
                true,
            )
            .unwrap();
        service.sync(&mut mac, None, NOW + 2).unwrap();
        assert!(mac.library.spaces.iter().any(|space| space.name == "Trips"));
        assert_eq!(service.state().sync.pending_edits, 0);
        assert_eq!(
            service.state().sync.last_error,
            None,
            "a good exchange clears it"
        );
    }

    #[test]
    fn commands_that_fail_say_why_and_change_nothing() {
        let mut mac = FakeMac::sample();
        let service = LibraryService::with_model(LibraryModel::default(), None);
        service.sync(&mut mac, None, NOW).unwrap();
        let before = service.state();
        let cases = [
            (
                LibraryCommand::SelectSpace { id: "gone".into() },
                LibraryModelError::UnknownSpace,
            ),
            (
                LibraryCommand::RenameSpace {
                    id: before.spaces[0].id.clone(),
                    name: "   ".into(),
                },
                LibraryModelError::EmptyName,
            ),
            (
                LibraryCommand::AddItem {
                    url: "javascript:alert(1)".into(),
                    title: String::new(),
                    shelf: Shelf::Pinned,
                    space_id: None,
                    before: None,
                    tab_id: None,
                },
                LibraryModelError::NotWebPage,
            ),
            (
                LibraryCommand::RemoveItem { id: "gone".into() },
                LibraryModelError::UnknownItem,
            ),
            (
                LibraryCommand::MoveTab {
                    tab_id: "t404".into(),
                    space_id: before.spaces[0].id.clone(),
                },
                LibraryModelError::UnknownTab,
            ),
            (
                LibraryCommand::RestoreTrash { entry: 99 },
                LibraryModelError::UnknownItem,
            ),
        ];
        for (command, expected) in cases {
            let name = format!("{command:?}");
            assert_eq!(service.handle(command, true), Err(expected), "{name}");
        }
        assert_eq!(service.state(), before);
    }
}
