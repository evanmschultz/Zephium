//! The chrome's IPC commands. Names and shapes are the contract mirrored in
//! `frame/src/app/mobile/ipc.ts`; arguments arrive camelCase. Commands that
//! wait on history or the network run off the main thread.

use tauri::{AppHandle, Manager};

use super::pages::{self, PageAction};
use super::{ops, Shared};
use crate::contract::{HistoryEntry, Settings, State, SyncStatus};
use crate::layout::Layout;

type Reply<T> = Result<T, String>;

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Reply<T> + Send + 'static) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) fn mobile_bootstrap(app: AppHandle) -> State {
    app.state::<Shared>().model().snapshot()
}

#[tauri::command]
pub(crate) fn tab_open(
    app: AppHandle,
    url: Option<String>,
    private: Option<bool>,
) -> Reply<String> {
    let id = ops::open_tab(&app, url.as_deref(), private.unwrap_or(false))?;
    // The page the person asked for takes the keyboard, as in Safari.
    pages::focus_active(&app);
    Ok(id)
}

#[tauri::command]
pub(crate) fn tab_close(app: AppHandle, id: String) -> Reply<()> {
    ops::close_tab(&app, id)
}

#[tauri::command]
pub(crate) fn tab_activate(app: AppHandle, id: String) -> Reply<()> {
    ops::activate_and_focus(&app, &id)
}

/// Opens tab `id` beside the tab in front (iPad): two panes side by side.
#[tauri::command]
pub(crate) fn tab_open_beside(app: AppHandle, id: String) -> Reply<()> {
    ops::open_beside(&app, &id)
}

/// Ends the split; the focused pane stays.
#[tauri::command]
pub(crate) fn split_close(app: AppHandle) -> Reply<()> {
    ops::close_split(&app)
}

#[tauri::command]
pub(crate) fn tab_navigate(app: AppHandle, id: String, input: String) -> Reply<()> {
    ops::navigate(&app, id, &input)?;
    pages::focus_active(&app);
    Ok(())
}

#[tauri::command]
pub(crate) fn tab_back(app: AppHandle, id: String) -> Reply<()> {
    ops::page_action(&app, id, PageAction::Back)
}

#[tauri::command]
pub(crate) fn tab_forward(app: AppHandle, id: String) -> Reply<()> {
    ops::page_action(&app, id, PageAction::Forward)
}

#[tauri::command]
pub(crate) fn tab_reload(app: AppHandle, id: String) -> Reply<()> {
    ops::page_action(&app, id, PageAction::Reload)
}

#[tauri::command]
pub(crate) fn tab_stop(app: AppHandle, id: String) -> Reply<()> {
    ops::page_action(&app, id, PageAction::Stop)
}

#[tauri::command]
pub(crate) fn tab_share(app: AppHandle, id: String) -> Reply<()> {
    ops::share(&app, id)
}

#[tauri::command]
pub(crate) fn tab_find(app: AppHandle, id: String) -> Reply<()> {
    ops::find(&app, id)
}

/// The page area the chrome leaves free and what covers it; see
/// `crate::layout::Layout`.
#[tauri::command]
pub(crate) fn chrome_set_layout(app: AppHandle, layout: Layout) {
    pages::set_layout(&app, layout);
}

/// Shows or puts away the navigation in the whole-screen layout, as the
/// floating button does.
#[tauri::command]
pub(crate) fn chrome_navigation(app: AppHandle, shown: bool) {
    ops::set_navigation(&app, shown);
}

#[tauri::command]
pub(crate) async fn history_search(
    app: AppHandle,
    query: String,
    limit: u32,
) -> Reply<Vec<HistoryEntry>> {
    blocking(move || Ok(ops::history_search(&app, &query, limit))).await
}

#[tauri::command]
pub(crate) async fn history_page(
    app: AppHandle,
    before: Option<i64>,
    limit: u32,
) -> Reply<Vec<HistoryEntry>> {
    blocking(move || Ok(ops::history_page(&app, before, limit))).await
}

#[tauri::command]
pub(crate) async fn history_forget(app: AppHandle, urls: Vec<String>) -> Reply<()> {
    blocking(move || ops::history_forget(&app, &urls)).await
}

#[tauri::command]
pub(crate) async fn history_clear(app: AppHandle, start: i64, end: i64) -> Reply<()> {
    blocking(move || ops::history_clear(&app, start, end)).await
}

#[tauri::command]
pub(crate) fn sync_pair(app: AppHandle, link: String) -> Reply<()> {
    ops::pair(&app, &link)
}

#[tauri::command]
pub(crate) fn sync_unpair(app: AppHandle) -> Reply<()> {
    ops::unpair(&app)
}

/// Forgets a pairing that waits for the Mac's approval, or one that ended.
#[tauri::command]
pub(crate) fn sync_pairing_cancel(app: AppHandle) -> Reply<()> {
    ops::cancel_pairing(&app)
}

/// Opens the camera scanner for the code the Mac shows.
#[tauri::command]
pub(crate) fn sync_scan(app: AppHandle) {
    super::scanner::open(&app);
}

#[tauri::command]
pub(crate) async fn sync_now(app: AppHandle) -> Reply<SyncStatus> {
    blocking(move || ops::sync_now(&app)).await
}

#[tauri::command]
pub(crate) fn sync_set_enabled(app: AppHandle, enabled: bool) {
    ops::set_sync_enabled(&app, enabled);
}

/// Opens the built-in Apple Pencil test page in a new tab.
#[tauri::command]
pub(crate) fn pencil_test_open(app: AppHandle) -> Reply<String> {
    ops::open_pencil_test(&app)
}

/// Opens the built-in keyboard and trackpad test page in a new tab.
#[tauri::command]
pub(crate) fn keyboard_test_open(app: AppHandle) -> Reply<String> {
    ops::open_keyboard_test(&app)
}

#[tauri::command]
pub(crate) fn settings_set(app: AppHandle, settings: Settings) {
    ops::set_settings(&app, settings);
}
