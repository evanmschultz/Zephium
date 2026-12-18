//! What the chrome's commands do, shared with the development driver.
//! Never call these while holding the model lock: page work they post can
//! report back through the same lock.

use tauri::{AppHandle, Manager};

use super::pages::{self, PageAction};
use super::{approval, emit_state, sync, Shared};
use crate::backend;
use crate::contract::{HistoryEntry, MacSession, Settings, SyncStatus};
use crate::input;
use crate::model::NEW_TAB_URL;
use crate::pencil_event::PENCIL_TEST_URL;
use crate::schedule::Trigger;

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

/// Opens the built-in Pencil test page in a new tab; the page view loads it
/// from the app, never from the network.
pub(crate) fn open_pencil_test(app: &AppHandle) -> Reply<String> {
    let id = app
        .state::<Shared>()
        .model()
        .open(PENCIL_TEST_URL, false)
        .map_err(|e| e.to_string())?;
    pages::refresh(app);
    emit_state(app);
    Ok(id)
}

pub(crate) fn close_tab(app: &AppHandle, id: String) -> Reply<()> {
    app.state::<Shared>()
        .model()
        .close(&id)
        .map_err(|e| e.to_string())?;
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
        model.settings = settings;
        changed
    };
    if blocking_changed {
        pages::set_blocking(app, settings.content_blocking);
    }
    save_prefs(app);
    emit_state(app);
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
    Ok(sync::run(app, &backend, &link))
}

/// The Mac's spaces; read only when a person asks. Blocks.
pub(crate) fn mac_session(app: &AppHandle) -> Reply<MacSession> {
    let link = app
        .state::<Shared>()
        .files()
        .and_then(|files| files.link())
        .ok_or("pair this device with your Mac first")?;
    backend::mac_session(&link)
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
