//! Spaces in the app: the chrome's `library` command, the changes to the tab
//! list it asks for, the space the keyboard switches to, and the event that
//! carries the library to the chrome. The library itself is
//! [`LibraryService`]; this module only joins it to the tab list.
//!
//! The space shown follows the tab in front: switching to a space brings
//! its last tab to the front (or the start page when it has none), and
//! showing a tab of another space shows that space.

use std::collections::HashMap;
use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager};

use super::{emit_state, lock, pages, Shared};
use crate::contract::State;
use crate::library_contract::{LibraryCommand, LibraryReply, LibraryState, LIBRARY_EVENT};
use crate::library_model::{TabEffect, TabRef};
use crate::library_sync::LibraryService;
use crate::schedule::Trigger;
use crate::shortcuts;

type Reply<T> = Result<T, String>;

const NOT_OPEN: &str = "spaces are still opening";

/// What the app keeps beside the library.
#[derive(Default)]
pub(crate) struct LibraryView {
    /// The state the chrome was sent last, so an unchanged one is not sent.
    sent: Mutex<Option<LibraryState>>,
    /// The tab ids the library last saw, in order.
    tabs: Mutex<Vec<String>>,
    /// The tab last in front in each space.
    fronts: Mutex<HashMap<String, String>>,
}

/// Runs one of the chrome's library commands.
#[tauri::command]
pub(crate) fn library(app: AppHandle, command: LibraryCommand) -> Reply<LibraryReply> {
    run(&app, command)
}

/// Runs a library command and makes the tab changes it asks for; shared
/// with the shortcuts and the development driver.
pub(crate) fn run(app: &AppHandle, command: LibraryCommand) -> Reply<LibraryReply> {
    let shared = app.state::<Shared>();
    let service = shared.library().ok_or(NOT_OPEN)?;
    let paired = shared.model().sync.paired;
    let selects = matches!(command, LibraryCommand::SelectSpace { .. });
    let before = service.current_space();
    let handled = service
        .handle(command, paired)
        .map_err(|error| error.to_string())?;
    let front = apply(app, service, handled.effects);
    if split_in_one_space(app, service) {
        pages::refresh(app);
    }
    // A new space shown (picked, or the one shown deleted) brings its own
    // tab forward, or its start page.
    let shown = selects || service.current_space() != before;
    if shown {
        show_front(app, service);
    }
    emit_state(app);
    emit_library(app);
    if handled.sync_soon {
        shared.sync.trigger(Trigger::Changed);
    }
    if front || shown {
        pages::focus_active(app);
    }
    Ok(handled.reply)
}

/// Two panes show one space: a split whose web tabs now sit in two spaces
/// (a pane moved to another space) ends, and the focused pane stays.
/// Returns whether it ended.
fn split_in_one_space(app: &AppHandle, service: &LibraryService) -> bool {
    let shared = app.state::<Shared>();
    let pair = {
        let model = shared.model();
        model
            .active_id()
            .and_then(|active| Some((active.to_owned(), model.split_partner(active)?)))
    };
    let Some((active, partner)) = pair else {
        return false;
    };
    let (here, there) = (service.space_of(&active), service.space_of(&partner));
    crate::split::spaces_differ(here.as_deref(), there.as_deref()) && shared.model().close_split()
}

/// Makes the tab changes a library change asks for, in order. True when a
/// tab came to the front.
pub(crate) fn apply(app: &AppHandle, service: &LibraryService, effects: Vec<TabEffect>) -> bool {
    let mut front = false;
    for effect in effects {
        let done = match effect {
            TabEffect::Open {
                url,
                title,
                space,
                item,
                activate,
            } => {
                let opened = {
                    let shared = app.state::<Shared>();
                    let mut model = shared.model();
                    let opened = if activate {
                        model.open(&url, false)
                    } else {
                        model.open_background(&url, false)
                    };
                    opened.inspect(|id| {
                        if let Ok(tab) = model.tab_mut(id) {
                            tab.title = title;
                        }
                    })
                };
                opened
                    .map(|id| {
                        service.place_tab(&id, space, item);
                        front |= activate;
                        pages::refresh(app);
                    })
                    .map_err(|error| error.to_string())
            }
            TabEffect::Activate { tab_id } => {
                let activated = app.state::<Shared>().model().activate(&tab_id);
                activated
                    .map(|()| {
                        front = true;
                        pages::refresh(app);
                    })
                    .map_err(|error| error.to_string())
            }
            TabEffect::Close { tab_id } => super::ops::close_tab(app, tab_id),
        };
        if let Err(error) = done {
            eprintln!("zephium-mobile: a tab change for spaces was not made: {error}");
        }
    }
    front
}

/// After the space shown changed: the tab last in front there comes to the
/// front, else its last tab, else none, and the start page shows the
/// space's Essentials.
fn show_front(app: &AppHandle, service: &LibraryService) {
    let Some(space) = service.current_space() else {
        return;
    };
    let ids = service.tabs_in_space(&space);
    let shared = app.state::<Shared>();
    let active = shared.model().active_id().map(str::to_owned);
    if active.is_some_and(|active| ids.contains(&active)) {
        return;
    }
    let remembered = lock(&shared.library_view.fronts)
        .get(&space)
        .filter(|id| ids.contains(id))
        .cloned();
    let next = remembered.or_else(|| ids.last().cloned());
    {
        let mut model = shared.model();
        match next {
            Some(id) => {
                let _ = model.activate(&id);
            }
            None => model.deactivate(),
        }
    }
    pages::refresh(app);
}

/// Brings the space shown's own tab forward (the one last in front there,
/// else its last), or its start page: an applet was left with nothing known
/// to go back to.
pub(crate) fn bring_front(app: &AppHandle) {
    let shared = app.state::<Shared>();
    if let Some(service) = shared.library() {
        show_front(app, service);
    }
}

/// Hands the tab list to the library after any change to it: new tabs go
/// to the space shown, the space shown follows the tab in front, and the
/// chrome hears of what changed. Called by [`emit_state`].
pub(crate) fn after_tabs(app: &AppHandle, state: &State) {
    let shared = app.state::<Shared>();
    let Some(service) = shared.library() else {
        return;
    };
    let refs: Vec<TabRef<'_>> = state
        .tabs
        .iter()
        .map(|tab| TabRef {
            id: &tab.id,
            url: &tab.url,
            title: &tab.title,
            private: tab.private,
        })
        .collect();
    let change = service.sync_tabs(&refs, state.active_id.as_deref());
    let moved = service.follow_active();
    if let Some(active) = state.active_id.as_deref() {
        if let Some(space) = service.space_of(active) {
            lock(&shared.library_view.fronts).insert(space, active.to_owned());
        }
    }
    let listed = {
        let mut seen = lock(&shared.library_view.tabs);
        let same = seen.len() == state.tabs.len()
            && seen.iter().zip(&state.tabs).all(|(id, tab)| *id == tab.id);
        if !same {
            *seen = state.tabs.iter().map(|tab| tab.id.clone()).collect();
        }
        !same
    };
    if change.presence {
        shared.sync.trigger(Trigger::Changed);
    }
    if change.placement || moved || listed {
        emit_library(app);
    }
}

/// Sends the library to the chrome when it changed since it was sent last.
pub(crate) fn emit_library(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let Some(service) = shared.library() else {
        return;
    };
    let state = service.state();
    let mut sent = lock(&shared.library_view.sent);
    if sent.as_ref() == Some(&state) {
        return;
    }
    if let Err(error) = app.emit(LIBRARY_EVENT, &state) {
        eprintln!("zephium-mobile: library event not sent: {error}");
    }
    *sent = Some(state);
}

/// The tab that comes to the front when tab `id` closes: its neighbour in
/// its own space, right then left, or none. None when `id` is not in front
/// (or spaces are not open), so the tab list decides.
pub(crate) fn next_after_close(app: &AppHandle, id: &str) -> Option<Option<String>> {
    let shared = app.state::<Shared>();
    let service = shared.library()?;
    if shared.model().active_id() != Some(id) {
        return None;
    }
    let ids = service.tabs_in_space(&service.space_of(id)?);
    let at = ids.iter().position(|tab| tab == id)?;
    Some(
        ids.get(at + 1)
            .or_else(|| at.checked_sub(1).and_then(|before| ids.get(before)))
            .cloned(),
    )
}

/// The tabs of the space shown, in order; None while spaces are not open.
pub(crate) fn shown_tabs(app: &AppHandle) -> Option<Vec<String>> {
    let shared = app.state::<Shared>();
    let service = shared.library()?;
    Some(service.tabs_in_space(&service.current_space()?))
}

/// How many spaces there are to switch between.
pub(crate) fn space_count(app: &AppHandle) -> usize {
    app.state::<Shared>()
        .library()
        .map_or(0, |service| service.state().spaces.len())
}

/// Shows space `number` (1 to 9), as Control-number does.
pub(crate) fn show_space(app: &AppHandle, number: u8) -> Reply<()> {
    let state = app.state::<Shared>().library().ok_or(NOT_OPEN)?.state();
    let space = usize::from(number)
        .checked_sub(1)
        .and_then(|index| state.spaces.get(index))
        .ok_or("no such space")?;
    run(
        app,
        LibraryCommand::SelectSpace {
            id: space.id.clone(),
        },
    )
    .map(drop)
}

/// Shows the next or the previous space, wrapping around.
pub(crate) fn step_space(app: &AppHandle, forward: bool) -> Reply<()> {
    let state = app.state::<Shared>().library().ok_or(NOT_OPEN)?.state();
    let current = state
        .current_space_id
        .as_deref()
        .and_then(|id| state.spaces.iter().position(|space| space.id == id));
    let index = shortcuts::step_tab(state.spaces.len(), current, forward).ok_or("no space")?;
    run(
        app,
        LibraryCommand::SelectSpace {
            id: state.spaces[index].id.clone(),
        },
    )
    .map(drop)
}
