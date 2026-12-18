//! The sync hub's [`LibraryHost`] on macOS, where the hub runs: it asks the
//! shell through [`ShellLibrary`]. A device's edit is decided by
//! `zephium_sync::library::apply` on the shell's own snapshot, inside the
//! shell's turn, and the shell applies the result like any other change.

use super::{SyncUndo, SyncUndoKind};
use crate::*;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};
use zephium_app::sync_library::{
    SyncLibraryApplied, SyncLibraryDecider, SyncLibraryEdit, SyncLibraryLoss, SyncLibraryRequest,
    SyncLibrarySnapshot, SyncLibraryWatcher, SyncSection, SyncSpace, SyncTab,
};
use zephium_core::ids::{ItemId, SpaceId};
use zephium_sync::library::{
    Applied, HostError, HostView, LibItem, LibSpace, Library, LibraryHost, Op, OpenTab, Outcome,
    Removed, Section,
};
use zephium_sync::presence::PresenceTab;

/// How long the hub waits on the shell before it answers that the browser
/// is busy; the device tries again at its next sync.
const SHELL_WAIT: Duration = Duration::from_secs(5);

/// Delivered to the main window when another device's open tabs or the
/// shared spaces changed; the sidebar reads them again.
const EVENT_SYNC_DEVICES_CHANGED: &str = "zephium:sync-devices-changed";

/// The host the hub serves, kept so the Settings and sidebar commands can
/// read the same shell.
static HOST: std::sync::OnceLock<Arc<ShellLibrary>> = std::sync::OnceLock::new();

/// The shell was asked to tell what the person removes from shared spaces.
static WATCHING: AtomicBool = AtomicBool::new(false);
/// The shell starts after the hub: how often, and how long, to look for it.
const WATCH_POLL: Duration = Duration::from_millis(250);
const WATCH_TRIES: u32 = 4 * 60 * 10;

/// How long the sidebar offers to undo a change made here that spread.
const UNDO_FOR: Duration = Duration::from_secs(10);
/// Changes of one kind this close together are undone together, as when
/// several tabs leave the Essentials at once.
const UNDO_JOINS: Duration = Duration::from_secs(3);

/// The sync hub's way into the shell.
pub(crate) struct ShellLibrary {
    app: tauri::AppHandle,
}

impl ShellLibrary {
    /// The host for `app`, kept for this module's commands too. It watches
    /// the shell as soon as the shell is up.
    pub(crate) fn install(app: tauri::AppHandle) -> Arc<Self> {
        let host = Arc::clone(HOST.get_or_init(|| Arc::new(Self { app })));
        let waiting = Arc::clone(&host);
        let _ = std::thread::Builder::new()
            .name("sync-watch".into())
            .spawn(move || {
                for _ in 0..WATCH_TRIES {
                    if waiting.watch() {
                        return;
                    }
                    std::thread::sleep(WATCH_POLL);
                }
            });
        host
    }

    /// Asks the shell, once, to tell what the person removes from the shared
    /// spaces here; each change is kept and offered for undo on a thread of
    /// its own, never in the shell's turn. True once asked.
    fn watch(&self) -> bool {
        if WATCHING.load(Ordering::Acquire) {
            return true;
        }
        let Some(shell) = self.app.try_state::<Handle>() else {
            return false;
        };
        if WATCHING.swap(true, Ordering::AcqRel) {
            return true;
        }
        let (losses, received) = std::sync::mpsc::channel::<Vec<SyncLibraryLoss>>();
        let app = self.app.clone();
        let started = std::thread::Builder::new()
            .name("sync-losses".into())
            .spawn(move || {
                for lost in received {
                    if note_losses(lost) {
                        let _ = try_emit_to_privileged(
                            &app,
                            MAIN_LABEL,
                            EVENT_SYNC_DEVICES_CHANGED,
                            &true,
                        );
                    }
                }
            });
        let watcher: Arc<SyncLibraryWatcher> = Arc::new(move |lost| {
            let _ = losses.send(lost);
        });
        if started.is_err()
            || !shell.dispatch(Command::SyncLibrary(Box::new(SyncLibraryRequest::Watch {
                watcher,
            })))
        {
            WATCHING.store(false, Ordering::Release);
            return false;
        }
        true
    }

    /// Sends `request` to the shell and waits for its answer. With a
    /// `turn`, a request the shell has not started by [`SHELL_WAIT`] is
    /// called off, and one it started is waited for to the end.
    fn ask<T>(
        &self,
        request: impl FnOnce(SyncSender<Option<T>>) -> SyncLibraryRequest,
        turn: Option<&ShellTurn>,
    ) -> Result<T, HostError> {
        let shell = self.app.try_state::<Handle>().ok_or(HostError)?;
        self.watch();
        let (reply, answer) = sync_channel(1);
        if !shell.dispatch(Command::SyncLibrary(Box::new(request(reply)))) {
            return Err(HostError);
        }
        wait_for(&answer, turn, SHELL_WAIT)
    }

    fn snapshot(&self) -> Result<SyncLibrarySnapshot, HostError> {
        self.ask(|reply| SyncLibraryRequest::Read { reply }, None)
    }
}

impl LibraryHost for ShellLibrary {
    fn read(&self) -> Result<HostView, HostError> {
        let snapshot = self.snapshot()?;
        Ok(HostView {
            name: mac_name(),
            spaces: library_of(&snapshot).0,
            tabs: presence_of(&snapshot),
        })
    }

    fn apply(&self, op: &Op, careful: bool) -> Result<Applied, HostError> {
        let decided: Arc<Mutex<Option<Applied>>> = Arc::new(Mutex::new(None));
        let turn = Arc::new(ShellTurn::default());
        let decide = decider(op.clone(), careful, Arc::clone(&turn), Arc::clone(&decided));
        let done: SyncLibraryApplied = self.ask(
            move |reply| SyncLibraryRequest::Apply { decide, reply },
            Some(&turn),
        )?;
        let applied = decided
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or(HostError)?;
        Ok(settled(applied, done))
    }

    fn preview(&self, op: &Op, careful: bool) -> Result<Applied, HostError> {
        let snapshot = self.snapshot()?;
        Ok(decide(&snapshot, op, careful).0)
    }

    fn devices_changed(&self) {
        let _ = try_emit_to_privileged(&self.app, MAIN_LABEL, EVENT_SYNC_DEVICES_CHANGED, &true);
    }
}

/// Where one edit sent to the shell stands. The hub stops waiting on a busy
/// shell; an edit the shell had not started by then must not change the
/// session later, when the hub has already answered that nothing happened.
#[derive(Debug, Default)]
struct ShellTurn(Mutex<TurnState>);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum TurnState {
    #[default]
    Queued,
    Started,
    CalledOff,
}

impl ShellTurn {
    fn state(&self) -> std::sync::MutexGuard<'_, TurnState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The shell's turn begins; false when the hub called the edit off.
    fn start(&self) -> bool {
        let mut state = self.state();
        if *state == TurnState::CalledOff {
            return false;
        }
        *state = TurnState::Started;
        true
    }

    /// The hub stops waiting; false when the shell already started, so the
    /// hub waits for it to end.
    fn call_off(&self) -> bool {
        let mut state = self.state();
        if *state == TurnState::Started {
            return false;
        }
        *state = TurnState::CalledOff;
        true
    }
}

/// The shell's answer within `wait`. Past it, a turn the shell started is
/// waited for to the end, and one it did not is called off.
fn wait_for<T>(
    answer: &Receiver<Option<T>>,
    turn: Option<&ShellTurn>,
    wait: Duration,
) -> Result<T, HostError> {
    match answer.recv_timeout(wait) {
        Ok(value) => value.ok_or(HostError),
        Err(RecvTimeoutError::Disconnected) => Err(HostError),
        Err(RecvTimeoutError::Timeout) => match turn {
            Some(turn) if !turn.call_off() => answer.recv().ok().flatten().ok_or(HostError),
            _ => Err(HostError),
        },
    }
}

/// The decider the shell runs in its turn for `op`: it leaves the decision in
/// `slot`, and decides nothing once the hub called the turn off.
fn decider(
    op: Op,
    careful: bool,
    turn: Arc<ShellTurn>,
    slot: Arc<Mutex<Option<Applied>>>,
) -> Arc<SyncLibraryDecider> {
    Arc::new(move |snapshot: &SyncLibrarySnapshot| {
        if !turn.start() {
            return Vec::new();
        }
        let (applied, edits) = decide(snapshot, &op, careful);
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(applied);
        edits
    })
}

/// What the device hears: an edit the shell could not apply at all did not
/// happen, whatever was decided.
fn settled(applied: Applied, done: SyncLibraryApplied) -> Applied {
    if applied.outcome == Outcome::Applied && done.applied == 0 && done.failed > 0 {
        Applied::outcome(Outcome::Refused)
    } else {
        applied
    }
}

/// This Mac's name as its owner set it, read once; "Mac" when unknown.
fn mac_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_os = "macos")]
        let read = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok());
        #[cfg(not(target_os = "macos"))]
        let read: Option<String> = None;
        read.map(|name| {
            name.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect::<String>()
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Mac".to_owned())
    })
    .clone()
}

fn item_of(tab: &SyncTab) -> LibItem {
    LibItem {
        id: tab.id.to_string(),
        url: tab.url.clone(),
        title: tab.title.clone(),
        folder: tab.folder.clone(),
    }
}

fn space_of(space: &SyncSpace) -> LibSpace {
    LibSpace {
        id: space.id.to_string(),
        name: space.name.clone(),
        look: space.look.clone(),
        essentials: space.essentials.iter().map(item_of).collect(),
        pinned: space.pinned.iter().map(item_of).collect(),
    }
}

/// The shared spaces as the library holds them, and this Mac's open tabs.
fn library_of(snapshot: &SyncLibrarySnapshot) -> (Vec<LibSpace>, Vec<OpenTab>) {
    let spaces = snapshot.spaces.iter().map(space_of).collect();
    let open = snapshot
        .spaces
        .iter()
        .flat_map(|space| {
            space.open.iter().map(|tab| OpenTab {
                space: space.id.to_string(),
                item: item_of(tab),
            })
        })
        .collect();
    (spaces, open)
}

/// This Mac's open tabs as other devices see them.
fn presence_of(snapshot: &SyncLibrarySnapshot) -> Vec<PresenceTab> {
    snapshot
        .spaces
        .iter()
        .flat_map(|space| {
            space.open.iter().map(|tab| PresenceTab {
                url: tab.url.clone(),
                title: tab.title.clone(),
                space: Some(space.id.to_string()),
                active: tab.active,
            })
        })
        .collect()
}

/// What `op` does to the snapshot, by the library's one rule and the Mac's
/// own ([`host_refuses`]), and the shell edits that make it so.
fn decide(
    snapshot: &SyncLibrarySnapshot,
    op: &Op,
    careful: bool,
) -> (Applied, Vec<SyncLibraryEdit>) {
    if host_refuses(snapshot, op, careful) {
        return (Applied::outcome(Outcome::Refused), Vec::new());
    }
    let (spaces, open) = library_of(snapshot);
    let mut library = Library {
        spaces: spaces.clone(),
        ..Library::default()
    };
    let mut after_open = open.clone();
    let applied = zephium_sync::library::apply(&mut library, op, careful, Some(&mut after_open));
    if applied.outcome != Outcome::Applied {
        return (applied, Vec::new());
    }
    let edits = edits_between((&spaces, &open), (&library.spaces, &after_open));
    (applied, edits)
}

/// The Mac's own rules, on top of the library's: a space a window other than
/// the focused one shows is not deleted, nor one shown at all in the careful
/// mode, and a tab a window shows does not leave its space.
fn host_refuses(snapshot: &SyncLibrarySnapshot, op: &Op, careful: bool) -> bool {
    match op {
        Op::SpaceDelete { id } => snapshot.spaces.iter().any(|space| {
            space.id.to_string() == *id && (space.shown_elsewhere || (careful && space.shown))
        }),
        Op::ItemMove { id, space, .. } => snapshot.spaces.iter().any(|held| {
            held.id.to_string() != *space
                && held
                    .essentials
                    .iter()
                    .chain(&held.pinned)
                    .chain(&held.open)
                    .any(|tab| tab.id.to_string() == *id && tab.shown)
        }),
        _ => false,
    }
}

type Held<'a> = (&'a [LibSpace], &'a [OpenTab]);

/// Every tab by id: its space, section and the tab after it in its list.
fn placements<'a>(
    (spaces, open): Held<'a>,
) -> HashMap<&'a str, (&'a str, Section, Option<&'a str>, &'a LibItem)> {
    let mut all = HashMap::new();
    for space in spaces {
        for (section, list) in [
            (Section::Essentials, &space.essentials),
            (Section::Pinned, &space.pinned),
        ] {
            for (at, item) in list.iter().enumerate() {
                let next = list.get(at + 1).map(|next| next.id.as_str());
                all.insert(item.id.as_str(), (space.id.as_str(), section, next, item));
            }
        }
    }
    for tab in open {
        all.insert(
            tab.item.id.as_str(),
            (tab.space.as_str(), Section::Open, None, &tab.item),
        );
    }
    all
}

fn section_of(section: Section) -> SyncSection {
    match section {
        Section::Essentials => SyncSection::Essentials,
        Section::Pinned => SyncSection::Pinned,
        Section::Open => SyncSection::Open,
    }
}

/// The shell edits that turn `before` into `after`: new spaces, changed
/// ones and their order, then closed tabs, then each list from its end so the
/// tab a new or moved one goes before is already in place, then deleted
/// spaces, whose tabs go with them.
fn edits_between(before: Held<'_>, after: Held<'_>) -> Vec<SyncLibraryEdit> {
    let space_id = |id: &str| zephium_core::ids::SpaceId::parse(id);
    let item_id = |id: &str| zephium_core::ids::ItemId::parse(id);
    let had: HashMap<&str, &LibSpace> = before
        .0
        .iter()
        .map(|space| (space.id.as_str(), space))
        .collect();
    let has: HashSet<&str> = after.0.iter().map(|space| space.id.as_str()).collect();
    let mut edits = Vec::new();
    for space in after.0 {
        let Some(id) = space_id(&space.id) else {
            continue;
        };
        match had.get(space.id.as_str()) {
            None => edits.push(SyncLibraryEdit::CreateSpace {
                id,
                name: space.name.clone(),
                look: space.look.clone(),
            }),
            Some(held) if held.name != space.name || held.look != space.look => {
                edits.push(SyncLibraryEdit::UpdateSpace {
                    id,
                    name: space.name.clone(),
                    look: space.look.clone(),
                });
            }
            Some(_) => {}
        }
    }
    // A new space goes last; any other order is sent whole.
    let expected: Vec<&str> = before
        .0
        .iter()
        .map(|space| space.id.as_str())
        .filter(|id| has.contains(id))
        .chain(
            after
                .0
                .iter()
                .map(|space| space.id.as_str())
                .filter(|id| !had.contains_key(id)),
        )
        .collect();
    if after.0.iter().map(|space| space.id.as_str()).ne(expected) {
        edits.push(SyncLibraryEdit::OrderSpaces(
            after
                .0
                .iter()
                .filter_map(|space| space_id(&space.id))
                .collect(),
        ));
    }
    let was = placements(before);
    let now = placements(after);
    for (id, (space, ..)) in &was {
        if !now.contains_key(id) && has.contains(space) {
            edits.extend(item_id(id).map(SyncLibraryEdit::RemoveTab));
        }
    }
    let mut lists: Vec<(&str, Section, Vec<&LibItem>)> = Vec::new();
    for space in after.0 {
        lists.push((
            &space.id,
            Section::Essentials,
            space.essentials.iter().collect(),
        ));
        lists.push((&space.id, Section::Pinned, space.pinned.iter().collect()));
        lists.push((
            &space.id,
            Section::Open,
            after
                .1
                .iter()
                .filter(|tab| tab.space == space.id)
                .map(|tab| &tab.item)
                .collect(),
        ));
    }
    for (space, section, list) in lists {
        let Some(space_id) = space_id(space) else {
            continue;
        };
        // A tab going back into a folder goes last in it, so those are
        // added in order, after the list's other tabs.
        let mut into_folders = Vec::new();
        for (at, item) in list.iter().enumerate().rev() {
            let Some(id) = item_id(&item.id) else {
                continue;
            };
            let next = (section != Section::Open)
                .then(|| list.get(at + 1).map(|next| next.id.as_str()))
                .flatten();
            let before_tab = next.and_then(item_id);
            match was.get(item.id.as_str()) {
                None if item.folder.is_some() => into_folders.push(SyncLibraryEdit::AddTab {
                    id,
                    space: space_id,
                    section: section_of(section),
                    url: item.url.clone(),
                    title: item.title.clone(),
                    before: None,
                    folder: item.folder.clone(),
                }),
                None => edits.push(SyncLibraryEdit::AddTab {
                    id,
                    space: space_id,
                    section: section_of(section),
                    url: item.url.clone(),
                    title: item.title.clone(),
                    // The next tab outside a folder: one inside cannot be
                    // named as a place among the section's own tabs.
                    before: (section != Section::Open)
                        .then(|| {
                            list[at + 1..]
                                .iter()
                                .find(|next| next.folder.is_none())
                                .and_then(|next| item_id(&next.id))
                        })
                        .flatten(),
                    folder: None,
                }),
                Some((was_space, was_section, was_next, _))
                    if *was_space != space
                        || *was_section != section
                        || (section != Section::Open && *was_next != next) =>
                {
                    edits.push(SyncLibraryEdit::MoveTab {
                        id,
                        space: space_id,
                        section: section_of(section),
                        before: before_tab,
                    });
                }
                Some(_) => {}
            }
        }
        edits.extend(into_folders.into_iter().rev());
    }
    for space in before.0 {
        if !has.contains(space.id.as_str()) {
            edits.extend(space_id(&space.id).map(SyncLibraryEdit::DeleteSpace));
        }
    }
    edits
}

fn lib_section(section: SyncSection) -> Section {
    match section {
        SyncSection::Essentials => Section::Essentials,
        SyncSection::Pinned => Section::Pinned,
        SyncSection::Open => Section::Open,
    }
}

/// The record a delete made here keeps, as a device's would. An Essential or
/// kept tab that became an open tab is still open here, but the devices drop
/// it: its record names the page under a new id, as the open tab keeps its
/// own and a restore of that id would find it and add nothing.
fn record_of(loss: &SyncLibraryLoss) -> Option<Removed> {
    match loss {
        SyncLibraryLoss::Space(space) => Some(Removed::Space {
            space: space_of(space),
            open: space.open.iter().map(item_of).collect(),
        }),
        SyncLibraryLoss::Tab {
            space,
            space_name,
            section,
            tab,
        } => Some(Removed::Item {
            space: space.to_string(),
            space_name: space_name.clone(),
            section: lib_section(*section),
            item: item_of(tab),
        }),
        SyncLibraryLoss::Unkept {
            space,
            space_name,
            section,
            tab,
            ..
        } => Some(Removed::Item {
            space: space.to_string(),
            space_name: space_name.clone(),
            section: lib_section(*section),
            item: LibItem {
                id: ItemId::generate().to_string(),
                ..item_of(tab)
            },
        }),
    }
}

/// An Essential or kept tab to put back where it was.
#[derive(Clone, Debug, PartialEq, Eq)]
struct KeepBack {
    id: ItemId,
    space: SpaceId,
    section: SyncSection,
    before: Option<ItemId>,
    /// The record kept of it, dropped once it is kept again.
    record: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UndoAction {
    /// Back into the Essentials or kept tabs, last first so each finds the
    /// tab it stood before.
    Keep(Vec<KeepBack>),
    /// Records of deletes made here, put back.
    Restore(Vec<i64>),
}

#[derive(Clone, Debug)]
struct Offer {
    view: SyncUndo,
    action: UndoAction,
    at: Instant,
}

static OFFER: Mutex<Option<Offer>> = Mutex::new(None);
static OFFERS: AtomicU64 = AtomicU64::new(0);

fn offer_slot() -> std::sync::MutexGuard<'static, Option<Offer>> {
    OFFER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What this change offers to undo, joined to the last offer when it is
/// of the same kind and came just before.
fn next_offer(
    last: Option<&Offer>,
    kind: SyncUndoKind,
    title: &str,
    action: UndoAction,
    now: Instant,
) -> Offer {
    let joined = last.filter(|last| {
        last.view.kind == kind && now.saturating_duration_since(last.at) < UNDO_JOINS
    });
    let (count, action) = match (joined.map(|last| (&last.view, &last.action)), action) {
        (Some((view, UndoAction::Keep(had))), UndoAction::Keep(more)) => (
            view.count
                .saturating_add(u32::try_from(more.len()).unwrap_or(u32::MAX)),
            UndoAction::Keep(had.iter().cloned().chain(more).collect()),
        ),
        (Some((view, UndoAction::Restore(had))), UndoAction::Restore(more)) => (
            view.count
                .saturating_add(u32::try_from(more.len()).unwrap_or(u32::MAX)),
            UndoAction::Restore(had.iter().copied().chain(more).collect()),
        ),
        (_, action) => {
            let count = match &action {
                UndoAction::Keep(list) => list.len(),
                UndoAction::Restore(list) => list.len(),
            };
            (u32::try_from(count).unwrap_or(u32::MAX), action)
        }
    };
    Offer {
        view: SyncUndo {
            key: format!("undo-{}", OFFERS.fetch_add(1, Ordering::Relaxed) + 1),
            kind,
            title: title.to_owned(),
            count,
        },
        action,
        at: now,
    }
}

/// Keeps a record of each delete made here, when a device is linked, and
/// offers to undo what spread to the devices. True when anything changed
/// that the sidebar or Settings show.
fn note_losses(lost: Vec<SyncLibraryLoss>) -> bool {
    let Some(sidecar) = sync_settings::sidecar() else {
        return false;
    };
    keep_losses(
        &sidecar,
        &mac_name(),
        &lost,
        zephium_sync::auth::now_unix(),
        &mut offer_slot(),
        Instant::now(),
    )
}

/// [`note_losses`] for one sync file and offer slot.
fn keep_losses(
    sidecar: &zephium_sync::sidecar::Sidecar,
    by: &str,
    lost: &[SyncLibraryLoss],
    now: i64,
    slot: &mut Option<Offer>,
    at: Instant,
) -> bool {
    let linked = sidecar
        .devices()
        .is_ok_and(|devices| devices.iter().any(zephium_sync::sidecar::Device::linked));
    if !linked {
        return false;
    }
    let careful = sidecar.careful_deletes().unwrap_or(false);
    let mut kept = Vec::new();
    let mut unkept: Vec<(SyncSection, KeepBack, String)> = Vec::new();
    for loss in lost {
        if let SyncLibraryLoss::Unkept {
            space,
            section,
            before,
            tab,
            ..
        } = loss
        {
            // In the careful mode the devices keep it as an open tab: nothing
            // is lost there to keep a record of.
            let record = (!careful)
                .then(|| record_of(loss))
                .flatten()
                .and_then(|removed| sidecar.add_trash(by, &removed, now).ok());
            unkept.push((
                *section,
                KeepBack {
                    id: tab.id,
                    space: *space,
                    section: *section,
                    before: *before,
                    record,
                },
                tab.title.clone(),
            ));
        } else if let Some(removed) = record_of(loss) {
            if let Ok(entry) = sidecar.add_trash(by, &removed, now) {
                if let SyncLibraryLoss::Tab { tab, .. } = loss {
                    kept.push((entry, tab.title.clone()));
                }
            }
        }
    }
    // In the careful mode nothing spreads as a removal: the devices keep
    // what went as open tabs.
    if !careful {
        if let Some((_, title)) = kept.first() {
            let action = UndoAction::Restore(kept.iter().map(|(entry, _)| *entry).collect());
            *slot = Some(next_offer(
                slot.as_ref(),
                SyncUndoKind::Removed,
                title,
                action,
                at,
            ));
        }
        for section in [SyncSection::Essentials, SyncSection::Pinned] {
            let back: Vec<&(SyncSection, KeepBack, String)> = unkept
                .iter()
                .filter(|(from, ..)| *from == section)
                .collect();
            let Some((_, _, title)) = back.first() else {
                continue;
            };
            let kind = if section == SyncSection::Essentials {
                SyncUndoKind::Essentials
            } else {
                SyncUndoKind::Pinned
            };
            let action = UndoAction::Keep(back.iter().map(|(_, keep, _)| keep.clone()).collect());
            *slot = Some(next_offer(slot.as_ref(), kind, title, action, at));
        }
    }
    true
}

/// The change made here that the sidebar offers to undo now, if any. A
/// sidebar drawn later shows only one made just now.
pub(super) fn undo_offer() -> Option<SyncUndo> {
    offer_slot()
        .as_ref()
        .filter(|offer| offer.at.elapsed() < UNDO_FOR)
        .map(|offer| offer.view.clone())
}

/// The offer `key` taken from `slot`, while it is the latest. A line the
/// person holds with the pointer, the keyboard or a screen reader stays as
/// long as it is held, so its Undo works however long that is.
fn take_offer(slot: &mut Option<Offer>, key: &str) -> Option<Offer> {
    if slot.as_ref().is_some_and(|offer| offer.view.key == key) {
        slot.take()
    } else {
        None
    }
}

/// Drops the records of what was kept again: nothing is left to restore.
fn forget_records(sidecar: &zephium_sync::sidecar::Sidecar, back: &[KeepBack]) {
    for record in back.iter().filter_map(|keep| keep.record) {
        let _ = sidecar.remove_trash(record);
    }
}

/// Undoes the change offered as `key`, once; false when it is no longer
/// offered or the browser could not.
pub(super) fn undo(key: &str) -> bool {
    let offer = take_offer(&mut offer_slot(), key);
    let (Some(offer), Some(host)) = (offer, HOST.get()) else {
        return false;
    };
    let done = match offer.action {
        UndoAction::Keep(back) => {
            let again = host.keep_again(&back);
            // A record stays for any that did not go back.
            if again == back.len() {
                if let Some(sidecar) = sync_settings::sidecar() {
                    forget_records(&sidecar, &back);
                }
            }
            again > 0
        }
        // Each record is put back, whatever the others do.
        UndoAction::Restore(entries) => {
            entries
                .into_iter()
                .map(restore)
                .filter(|done| *done)
                .count()
                > 0
        }
    };
    host.devices_changed();
    done
}

impl ShellLibrary {
    /// Puts Essentials and kept tabs that became open tabs back in place;
    /// how many went back.
    fn keep_again(&self, back: &[KeepBack]) -> usize {
        let back = back.to_vec();
        let decide: Arc<SyncLibraryDecider> = Arc::new(move |_: &SyncLibrarySnapshot| {
            back.iter()
                .rev()
                .map(|keep| SyncLibraryEdit::MoveTab {
                    id: keep.id,
                    space: keep.space,
                    section: keep.section,
                    before: keep.before,
                })
                .collect()
        });
        self.ask(|reply| SyncLibraryRequest::Apply { decide, reply }, None)
            .map_or(0, |done| done.applied)
    }
}

/// Puts back record `entry` of a synced delete, as a device's restore does.
pub(super) fn restore(entry: i64) -> bool {
    let (Some(host), Some(sidecar)) = (HOST.get(), sync_settings::sidecar()) else {
        return false;
    };
    let restored = zephium_sync::hub::restore_trash(
        host.as_ref(),
        &sidecar,
        entry,
        zephium_sync::auth::now_unix(),
    );
    host.devices_changed();
    restored.is_ok_and(|outcome| outcome != Outcome::Refused)
}

/// The profile linked devices share, when the hub runs and the browser is up.
pub(super) fn shared_profile() -> Option<String> {
    let snapshot = HOST.get()?.snapshot().ok()?;
    Some(snapshot.profile.to_string())
}

#[cfg(test)]
mod tests;
