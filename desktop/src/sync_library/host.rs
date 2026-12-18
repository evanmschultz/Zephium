//! The sync hub's [`LibraryHost`] on macOS, where the hub runs: it asks the
//! shell through [`ShellLibrary`]. A device's edit is decided by
//! `zephium_sync::library::apply` on the shell's own snapshot, inside the
//! shell's turn, and the shell applies the result like any other change.

use crate::*;
use std::collections::HashSet;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::Duration;
use zephium_app::sync_library::{
    SyncLibraryApplied, SyncLibraryDecider, SyncLibraryEdit, SyncLibraryRequest,
    SyncLibrarySnapshot, SyncSection, SyncSpace, SyncTab,
};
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

/// The sync hub's way into the shell.
pub(crate) struct ShellLibrary {
    app: tauri::AppHandle,
}

impl ShellLibrary {
    /// The host for `app`, kept for this module's commands too.
    pub(crate) fn install(app: tauri::AppHandle) -> Arc<Self> {
        Arc::clone(HOST.get_or_init(|| Arc::new(Self { app })))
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
        for (at, item) in list.iter().enumerate().rev() {
            let Some(id) = item_id(&item.id) else {
                continue;
            };
            let next = (section != Section::Open)
                .then(|| list.get(at + 1).map(|next| next.id.as_str()))
                .flatten();
            let before_tab = next.and_then(item_id);
            match was.get(item.id.as_str()) {
                None => edits.push(SyncLibraryEdit::AddTab {
                    id,
                    space: space_id,
                    section: section_of(section),
                    url: item.url.clone(),
                    title: item.title.clone(),
                    before: before_tab,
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
    }
    for space in before.0 {
        if !has.contains(space.id.as_str()) {
            edits.extend(space_id(&space.id).map(SyncLibraryEdit::DeleteSpace));
        }
    }
    edits
}

/// What deleting `space` here removes, as the record a synced delete keeps,
/// or None when the space is not shared.
fn removed_space(snapshot: &SyncLibrarySnapshot, space: &str) -> Option<Removed> {
    let held = snapshot
        .spaces
        .iter()
        .find(|held| held.id.to_string() == space)?;
    Some(Removed::Space {
        space: space_of(held),
        open: held.open.iter().map(item_of).collect(),
    })
}

/// This Mac's name and what deleting `space` will remove, read from the
/// shell, when the hub runs and the space is shared.
pub(super) fn removal_record(space: &str) -> Option<(String, Removed)> {
    let snapshot = HOST.get()?.snapshot().ok()?;
    Some((mac_name(), removed_space(&snapshot, space)?))
}

/// The profile linked devices share, when the hub runs and the browser is up.
pub(super) fn shared_profile() -> Option<String> {
    let snapshot = HOST.get()?.snapshot().ok()?;
    Some(snapshot.profile.to_string())
}

#[cfg(test)]
mod tests;
