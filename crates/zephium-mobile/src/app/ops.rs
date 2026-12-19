//! What the chrome's commands do, shared with the development driver.
//! Never call these while holding the model lock: page work they post can
//! report back through the same lock.

use tauri::{AppHandle, Manager};

use tauri::Emitter;

use super::pages::{self, PageAction};
use super::{approval, emit_state, library, sync, Shared};
use crate::backend;
use crate::contract::{ChromeCommand, HistoryEntry, Settings, SyncStatus, COMMAND_EVENT};
use crate::input;
use crate::model::{Leave, NEW_TAB_URL};
use crate::nav_button::{Anchor, DeviceClass};
use crate::pencil_event::PENCIL_TEST_URL;
use crate::schedule::{Scope, Trigger};
use crate::shortcuts::{self, Shortcut};
use crate::split::{self, Side};
use crate::test_pages::KEYBOARD_TEST_URL;

type Reply<T> = Result<T, String>;

const HISTORY_NOT_OPEN: &str = "history is still opening";

/// Opens a tab with an address or search words, or a blank tab.
pub(crate) fn open_tab(app: &AppHandle, input: Option<&str>, private: bool) -> Reply<String> {
    let id = {
        let shared = app.state::<Shared>();
        let mut model = shared.model();
        let url = match input.map(str::trim) {
            Some(text) if !text.is_empty() => input::resolve(text, model.settings.search_engine),
            _ => NEW_TAB_URL.to_owned(),
        };
        model.open(&url, private).map_err(|e| e.to_string())?
    };
    pages::refresh(app);
    emit_state(app);
    Ok(id)
}

/// Opens a link in a new tab after the active one and leaves the active tab
/// shown, as Open in Background does.
pub(crate) fn open_background(app: &AppHandle, url: &str, private: bool) -> Reply<String> {
    let id = app
        .state::<Shared>()
        .model()
        .open_background(url, private)
        .map_err(|e| e.to_string())?;
    pages::refresh(app);
    emit_state(app);
    Ok(id)
}

/// Opens a built-in test page in a new tab; the page view loads it from the
/// app, never from the network.
fn open_builtin(app: &AppHandle, url: &str) -> Reply<String> {
    let id = app
        .state::<Shared>()
        .model()
        .open(url, false)
        .map_err(|e| e.to_string())?;
    pages::refresh(app);
    emit_state(app);
    pages::focus_active(app);
    Ok(id)
}

/// Opens the built-in Apple Pencil test page in a new tab.
pub(crate) fn open_pencil_test(app: &AppHandle) -> Reply<String> {
    open_builtin(app, PENCIL_TEST_URL)
}

/// Opens the built-in keyboard and trackpad test page in a new tab.
pub(crate) fn open_keyboard_test(app: &AppHandle) -> Reply<String> {
    open_builtin(app, KEYBOARD_TEST_URL)
}

/// The active tab's id, or a refusal a shortcut reports.
fn active(app: &AppHandle) -> Reply<String> {
    app.state::<Shared>()
        .model()
        .active_id()
        .map(str::to_owned)
        .ok_or_else(|| "no tab is open".to_owned())
}

/// Closes the active tab, as Command-W does; the page shown next takes the
/// keyboard focus.
pub(crate) fn close_active(app: &AppHandle) -> Reply<()> {
    close_tab(app, active(app)?)?;
    pages::focus_active(app);
    Ok(())
}

/// Brings back the tab closed last, where it was.
pub(crate) fn reopen_tab(app: &AppHandle) -> Reply<()> {
    let reopened = app
        .state::<Shared>()
        .model()
        .reopen()
        .map_err(|e| e.to_string())?;
    if reopened.is_none() {
        return Err("no closed tab to reopen".into());
    }
    pages::refresh(app);
    emit_state(app);
    pages::focus_active(app);
    Ok(())
}

/// The tabs the tab shortcuts walk: the space shown's, in order.
pub(crate) fn shown_tabs(app: &AppHandle) -> Vec<String> {
    library::shown_tabs(app).unwrap_or_else(|| {
        let shared = app.state::<Shared>();
        let model = shared.model();
        (0..model.tab_count())
            .filter_map(|index| model.id_at(index).map(str::to_owned))
            .collect()
    })
}

/// Shows the next or the previous tab of the space shown, wrapping around.
pub(crate) fn step_tab(app: &AppHandle, forward: bool) -> Reply<()> {
    let tabs = shown_tabs(app);
    let active = app.state::<Shared>().model().active_id().map(str::to_owned);
    let current = active.and_then(|active| tabs.iter().position(|id| *id == active));
    let id = shortcuts::step_tab(tabs.len(), current, forward).map(|index| tabs[index].clone());
    show(app, id)
}

/// Shows tab `number` (1 to 8) of the space shown, or its last tab for 9.
pub(crate) fn show_tab(app: &AppHandle, number: u8) -> Reply<()> {
    let tabs = shown_tabs(app);
    let id = shortcuts::numbered_tab(tabs.len(), number).map(|index| tabs[index].clone());
    show(app, id)
}

fn show(app: &AppHandle, id: Option<String>) -> Reply<()> {
    let id = id.ok_or("no such tab")?;
    activate(app, &id)?;
    pages::focus_active(app);
    Ok(())
}

/// A step the active tab's page takes, as the bar's buttons do.
pub(crate) fn active_page_action(app: &AppHandle, action: PageAction) -> Reply<()> {
    page_action(app, active(app)?, action)
}

/// Shows the find bar over the active page (`None`), or goes to its next
/// or previous match.
pub(crate) fn find_active(app: &AppHandle, forward: Option<bool>) -> Reply<()> {
    let id = active(app)?;
    match forward {
        None => find(app, id),
        Some(forward) => {
            pages::find_step(app, id, forward);
            Ok(())
        }
    }
}

/// Zooms the active page with a zoom shortcut.
pub(crate) fn zoom_active(app: &AppHandle, shortcut: Shortcut) -> Reply<()> {
    pages::zoom(app, active(app)?, shortcut);
    Ok(())
}

/// Asks the chrome to act, as a shortcut does: open a sheet, start a tab,
/// show or hide the sidebar.
pub(crate) fn chrome_command(app: &AppHandle, command: ChromeCommand) {
    if let Err(error) = app.emit(COMMAND_EVENT, command) {
        eprintln!("zephium-mobile: chrome command not sent: {error}");
    }
}

/// Closes a tab. When it was in front, its neighbour in its own space
/// comes to the front, or none (the start page of that space).
pub(crate) fn close_tab(app: &AppHandle, id: String) -> Reply<()> {
    let next = library::next_after_close(app, &id);
    {
        let shared = app.state::<Shared>();
        let mut model = shared.model();
        // The focused pane of a split closing leaves the pane beside it in
        // front, not a neighbour in the list.
        let beside = model.active_id() == Some(id.as_str()) && model.split_partner(&id).is_some();
        model.close(&id).map_err(|e| e.to_string())?;
        match next.filter(|_| !beside) {
            Some(Some(next)) => {
                let _ = model.activate(&next);
            }
            Some(None) => model.deactivate(),
            None => {}
        }
    }
    pages::close(app, id);
    emit_state(app);
    Ok(())
}

pub(crate) fn activate(app: &AppHandle, id: &str) -> Reply<()> {
    app.state::<Shared>()
        .model()
        .activate(id)
        .map_err(|e| e.to_string())?;
    pages::refresh(app);
    emit_state(app);
    Ok(())
}

/// Activates tab `id` from the chrome (a tap on it, or Return on it): its
/// page takes the keyboard focus, as in Safari.
pub(crate) fn activate_and_focus(app: &AppHandle, id: &str) -> Reply<()> {
    activate(app, id)?;
    pages::focus_active(app);
    Ok(())
}

pub(crate) fn navigate(app: &AppHandle, id: String, text: &str) -> Reply<()> {
    let url = {
        let shared = app.state::<Shared>();
        let mut model = shared.model();
        let url = input::resolve(text, model.settings.search_engine);
        let tab = model.tab_mut(&id).map_err(|e| e.to_string())?;
        tab.url.clone_from(&url);
        tab.loading = true;
        tab.progress = 0.0;
        tab.error = None;
        url
    };
    pages::navigate(app, id, url);
    emit_state(app);
    Ok(())
}

pub(crate) fn page_action(app: &AppHandle, id: String, action: PageAction) -> Reply<()> {
    let failed = {
        let shared = app.state::<Shared>();
        let mut model = shared.model();
        let tab = model.tab_mut(&id).map_err(|e| e.to_string())?;
        tab.error.take().map(|_| tab.url.clone())
    };
    match (failed, action) {
        // A reload after a failure tries the failed address again; the view
        // still holds the page before it.
        (Some(url), PageAction::Reload) => return navigate(app, id, &url),
        (Some(_), _) => {
            pages::refresh(app);
            emit_state(app);
        }
        (None, _) => {}
    }
    pages::act(app, id, action);
    Ok(())
}

/// Opens the share sheet for the tab's page.
pub(crate) fn share(app: &AppHandle, id: String) -> Reply<()> {
    let url = app
        .state::<Shared>()
        .model()
        .tab(&id)
        .map(|tab| tab.url.clone())
        .ok_or("unknown tab")?;
    if url == NEW_TAB_URL {
        return Err("nothing to share on a new tab".into());
    }
    pages::share(app, id, url);
    Ok(())
}

/// Shows the find bar over the tab's page.
pub(crate) fn find(app: &AppHandle, id: String) -> Reply<()> {
    if app.state::<Shared>().model().tab(&id).is_none() {
        return Err("unknown tab".into());
    }
    pages::find(app, id);
    Ok(())
}

fn save_prefs(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let prefs = shared.prefs();
    if let Some(files) = shared.files() {
        if let Err(error) = files.save_prefs(&prefs) {
            eprintln!("zephium-mobile: settings not saved: {error}");
        }
    }
}

pub(crate) fn set_settings(app: &AppHandle, settings: Settings) {
    let blocking_changed = {
        let shared = app.state::<Shared>();
        let mut model = shared.model();
        let changed = model.settings.content_blocking != settings.content_blocking;
        // A new page layout starts with the navigation put away, so closing
        // Settings shows what it does.
        if model.settings.page_layout != settings.page_layout {
            model.navigation = false;
        }
        model.settings = settings;
        changed
    };
    if blocking_changed {
        pages::set_blocking(app, settings.content_blocking);
    }
    save_prefs(app);
    emit_state(app);
}

/// Shows or puts away the navigation in the whole-screen layout.
pub(crate) fn set_navigation(app: &AppHandle, shown: bool) {
    let changed = {
        let shared = app.state::<Shared>();
        let mut model = shared.model();
        let changed = model.navigation != shown;
        model.navigation = shown;
        changed
    };
    if changed {
        emit_state(app);
    }
}

/// Leaves the applet that fills the screen for what was in front before
/// it, as its Back button and Option-Command-B do. Its tab stays open, so the
/// applet keeps its state. With nothing to go back to (after a relaunch, or
/// that tab closed) the space shown brings its own tab forward.
pub(crate) fn leave_applet(app: &AppHandle) -> Reply<()> {
    let left = app.state::<Shared>().model().leave_applet();
    match left {
        Leave::NotInApplet => return Err("no applet is in front".into()),
        Leave::Unknown => library::bring_front(app),
        Leave::Tab(_) | Leave::Start => {}
    }
    pages::refresh(app);
    emit_state(app);
    pages::focus_active(app);
    Ok(())
}

/// Refuses split work on an iPhone, which never splits.
fn pad_only() -> Reply<()> {
    if super::split_host::is_pad() {
        Ok(())
    } else {
        Err("only an iPad shows two pages side by side".into())
    }
}

/// Opens tab `id` beside the tab in front, as "Open beside" does; `id`
/// takes the focus. iPad only.
pub(crate) fn open_beside(app: &AppHandle, id: &str) -> Reply<()> {
    pad_only()?;
    // Two panes show one space: a tab of another space is refused.
    let shared = app.state::<Shared>();
    let focused = shared.model().active_id().map(str::to_owned);
    if let (Some(service), Some(focused)) = (shared.library(), focused) {
        let (here, there) = (service.space_of(&focused), service.space_of(id));
        if split::spaces_differ(here.as_deref(), there.as_deref()) {
            return Err("that tab is in another space".into());
        }
    }
    app.state::<Shared>()
        .model()
        .open_beside(id)
        .map_err(|e| e.to_string())?;
    pages::refresh(app);
    emit_state(app);
    pages::focus_active(app);
    Ok(())
}

/// Opens applet `name` beside the tab in front, as a pane. iPad only. The
/// caller checks that the applet is added.
pub(crate) fn open_applet_beside(app: &AppHandle, name: &str) -> Reply<String> {
    pad_only()?;
    let id = app
        .state::<Shared>()
        .model()
        .open_applet_beside(name)
        .map_err(|e| e.to_string())?;
    pages::refresh(app);
    emit_state(app);
    pages::focus_active(app);
    Ok(id)
}

/// Ends the split, as "Close split" does: the focused pane stays, alone.
pub(crate) fn close_split(app: &AppHandle) -> Reply<()> {
    if !app.state::<Shared>().model().close_split() {
        return Err("no pages are side by side".into());
    }
    pages::refresh(app);
    emit_state(app);
    pages::focus_active(app);
    Ok(())
}

/// Gives the focus to the pane on `side`, as Option-Command-[ and ] do,
/// and says which pane took it. On the main thread.
pub(crate) fn focus_pane(app: &AppHandle, side: Side) -> Reply<()> {
    let tab = app
        .state::<Shared>()
        .model()
        .focus_pane(side)
        .ok_or("that pane is focused already")?;
    pages::refresh(app);
    emit_state(app);
    pages::focus_active(app);
    announce_focused(app, &tab);
    Ok(())
}

/// Says which pane took the focus: by the keys, or by a touch in it.
pub(crate) fn announce_focused(app: &AppHandle, tab: &str) {
    let name = app
        .state::<Shared>()
        .model()
        .tab(tab)
        .map(|tab| split::pane_name(&tab.url, &tab.title))
        .unwrap_or_default();
    super::ui::announce(&split::focused_text(&name));
}

/// Moves the divider by `by` of the width, as the keyboard and VoiceOver
/// do; returns the share the left pane shows next. On the main thread.
pub(crate) fn step_split(app: &AppHandle, by: f64) -> Reply<f64> {
    let (from, layout) = super::split_host::shown_ratio().ok_or("no pages are side by side")?;
    let to = layout.clamp(from + by);
    if app.state::<Shared>().model().set_split_ratio(to) {
        pages::refresh(app);
        emit_state(app);
    }
    Ok(to)
}

/// Sets how the split shares the width, as a drag of the divider does;
/// kept on disk once the drag is `done`.
pub(crate) fn set_split_ratio(app: &AppHandle, ratio: f64, done: bool) {
    if app.state::<Shared>().model().set_split_ratio(ratio) {
        pages::refresh(app);
    }
    if done {
        emit_state(app);
    }
}

/// Opens the sheet with the spaces and the applets, as a long press on the
/// Back button and Option-Command-T do while an applet fills the screen.
pub(crate) fn open_switcher(app: &AppHandle) {
    super::keys::focus_chrome();
    chrome_command(app, ChromeCommand::Tabs);
}

/// Shows the navigation and asks the chrome to open its address field, as
/// Command-L does.
pub(crate) fn show_address(app: &AppHandle) {
    set_navigation(app, true);
    chrome_command(app, ChromeCommand::Address);
}

/// Keeps where the floating navigation button rests on this kind of device.
pub(crate) fn set_button_anchor(app: &AppHandle, class: DeviceClass, anchor: Anchor) {
    app.state::<Shared>().model().button.set(class, anchor);
    save_prefs(app);
}

pub(crate) fn set_sync_enabled(app: &AppHandle, enabled: bool) {
    app.state::<Shared>().model().sync.enabled = enabled;
    save_prefs(app);
    emit_state(app);
    if enabled {
        app.state::<Shared>().sync.trigger(Trigger::Manual);
    }
}

/// Starts pairing with the link the person confirmed: the phone asks the
/// Mac, shows the code, and is paired only once the Mac approves it.
pub(crate) fn pair(app: &AppHandle, text: &str) -> Reply<()> {
    let shared = app.state::<Shared>();
    let files = shared.files().ok_or(HISTORY_NOT_OPEN)?;
    let pending = files.begin_pairing(text, zephium_sync::auth::now_unix())?;
    approval::start(app, &pending);
    Ok(())
}

/// Forgets a pairing that waits for the Mac's approval, or one that ended.
pub(crate) fn cancel_pairing(app: &AppHandle) -> Reply<()> {
    approval::cancel(app)
}

pub(crate) fn unpair(app: &AppHandle) -> Reply<()> {
    approval::cancel(app)?;
    let shared = app.state::<Shared>();
    if let Some(files) = shared.files() {
        files.unpair().map_err(|error| error.to_string())?;
    }
    {
        let mut model = shared.model();
        let enabled = model.sync.enabled;
        model.sync = backend::sync_status(None, enabled, None, None);
    }
    emit_state(app);
    Ok(())
}

/// Syncs now and returns the result; blocks for the run.
pub(crate) fn sync_now(app: &AppHandle) -> Reply<SyncStatus> {
    let shared = app.state::<Shared>();
    let link = shared
        .files()
        .and_then(|files| files.link())
        .ok_or("pair this device with your Mac first")?;
    if !shared.model().sync.enabled {
        return Err("sync is turned off".into());
    }
    let backend = shared.backend().ok_or(HISTORY_NOT_OPEN)?;
    Ok(sync::run(app, Some(&backend), &link, Scope::Full))
}

pub(crate) fn history_search(app: &AppHandle, query: &str, limit: u32) -> Vec<HistoryEntry> {
    app.state::<Shared>()
        .backend()
        .map(|backend| backend.search(query, limit))
        .unwrap_or_default()
}

pub(crate) fn history_page(app: &AppHandle, before: Option<i64>, limit: u32) -> Vec<HistoryEntry> {
    app.state::<Shared>()
        .backend()
        .map(|backend| backend.page(before, limit))
        .unwrap_or_default()
}

pub(crate) fn history_forget(app: &AppHandle, urls: &[String]) -> Reply<()> {
    let backend = app.state::<Shared>().backend().ok_or(HISTORY_NOT_OPEN)?;
    backend.forget(urls)
}

pub(crate) fn history_clear(app: &AppHandle, start: i64, end: i64) -> Reply<()> {
    let backend = app.state::<Shared>().backend().ok_or(HISTORY_NOT_OPEN)?;
    backend.clear(start, end)
}
