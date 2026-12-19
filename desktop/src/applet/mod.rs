//! Applets on the Mac: a web app the person pairs (such as the study app
//! Lära) runs from a copy kept here, keeps its notes in a local change log
//! and syncs them with its own server over Tailscale HTTPS. The logic is the
//! shared `zephium-applet` crate, the same one iPhone and iPad use; this
//! module is the Mac glue.
//!
//! - [`rules`]: plain data, tested on any host: input bounds, the view rect,
//!   and which applet view shows.
//! - `hub` (macOS): the paired applets, their stores and copies, the ordered
//!   door-call thread, the sync thread, pairing and removal.
//! - `view` (macOS): one raw WKWebView per opened applet, a child of the main
//!   window, serving `applet://<name>/` and nothing else.
//! - `door` (macOS): the page's `window.appletHost` message handler.
//! - `keychain` (macOS): the keys of outside AI connections.
//! - [`stage`]: plain data, tested on any host: the applet left open and
//!   its stage, kept across launches in the applet folder.
//! - `menu` (macOS): "Back to Browser" in View while an applet shows.
//!
//! An open applet takes the whole window under the chrome's band: the shell
//! takes every page off the stage (`zephium_app`'s applet stage) and the
//! applet's view has the keyboard until the person goes back.
//!
//! Every command answers only the main window's chrome. Off macOS each one
//! says applets are not available here.

mod rules;
#[cfg(any(target_os = "macos", test))]
mod stage;

#[cfg(target_os = "macos")]
mod door;
#[cfg(target_os = "macos")]
mod hub;
#[cfg(target_os = "macos")]
mod keychain;
#[cfg(target_os = "macos")]
mod menu;
#[cfg(target_os = "macos")]
mod view;

use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::WebviewWindow;

use super::{authorize, CallerPolicy};
pub(crate) use rules::AppletRect;

/// What a command says off macOS.
#[cfg(not(target_os = "macos"))]
const NOT_HERE: &str = "applets are not available on this computer yet";

/// Starts the applet host: its stores live in `<data_dir>/applets`.
#[cfg(target_os = "macos")]
pub(crate) fn start(app: &tauri::AppHandle, data_dir: &std::path::Path) {
    hub::start(app, data_dir);
    menu::listen(app);
}

/// One paired applet as Settings shows it.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct AppletSummary {
    pub(crate) name: String,
    /// The applet server's name and port, as a person reads it.
    pub(crate) server: String,
    /// When the last sync round finished, in Unix milliseconds.
    #[specta(type = Option<f64>)]
    pub(crate) last_sync_at: Option<u64>,
    pub(crate) last_error: Option<String>,
    /// Notes and files made here that the server has not taken yet.
    pub(crate) pending_entries: u32,
    pub(crate) pending_blobs: u32,
    pub(crate) syncing: bool,
    /// A copy of the applet is on this Mac, so it opens offline.
    pub(crate) ready: bool,
    /// It held the window when Zephium last closed, or holds it now: the
    /// chrome opens it again as it starts.
    #[serde(default)]
    #[specta(optional)]
    pub(crate) resume: bool,
}

/// One outside AI connection as Settings shows it: never its key.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct AppletConnection {
    pub(crate) name: String,
    /// The https address and path prefix, such as https://api.openai.com/v1.
    pub(crate) base: String,
}

/// How a pasted pairing link ended.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum AppletPairing {
    /// The person confirmed and the applet is kept; `message` says so.
    Paired { message: String },
    /// The person said no in the native dialog.
    Cancelled,
    /// The link or the pairing was refused; `message` says why.
    Refused { message: String },
}

/// The answer of a command that changes one applet.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum AppletDone {
    Done,
    Refused { message: String },
}

/// One applet after a sync the person asked for.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum AppletSynced {
    Synced { applet: AppletSummary },
    Refused { message: String },
}

/// An applet's outside AI connections after a read or a change.
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum AppletConnections {
    List { connections: Vec<AppletConnection> },
    Refused { message: String },
}

fn refused_done(message: impl Into<String>) -> AppletDone {
    AppletDone::Refused {
        message: message.into(),
    }
}

fn refused_connections(message: impl Into<String>) -> AppletConnections {
    AppletConnections::Refused {
        message: message.into(),
    }
}

/// The paired applets.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applets_list(caller: WebviewWindow) -> Vec<AppletSummary> {
    if !authorize(&caller, CallerPolicy::Main, "applets_list") {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    {
        let app = caller.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || hub::list(&app))
            .await
            .unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// A link pasted in Settings: checked, then a native dialog asks the person
/// to confirm before anything is kept.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_pair(caller: WebviewWindow, link: String) -> AppletPairing {
    if !authorize(&caller, CallerPolicy::Main, "applet_pair") {
        return AppletPairing::Refused {
            message: rules::REFUSED.into(),
        };
    }
    if let Err(message) = rules::check_link(&link) {
        return AppletPairing::Refused { message };
    }
    #[cfg(target_os = "macos")]
    {
        hub::pair_pasted(&caller, link.trim()).await
    }
    #[cfg(not(target_os = "macos"))]
    AppletPairing::Refused {
        message: NOT_HERE.into(),
    }
}

/// One sync round now; entries the server refused go again.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_sync_now(caller: WebviewWindow, name: String) -> AppletSynced {
    if !authorize(&caller, CallerPolicy::Main, "applet_sync_now") {
        return AppletSynced::Refused {
            message: rules::REFUSED.into(),
        };
    }
    if let Err(message) = rules::check_name(&name) {
        return AppletSynced::Refused { message };
    }
    #[cfg(target_os = "macos")]
    {
        hub::sync_now(caller.app_handle(), name).await
    }
    #[cfg(not(target_os = "macos"))]
    AppletSynced::Refused {
        message: NOT_HERE.into(),
    }
}

/// Shows applet `name` over `rect` of the main window (CSS px from its top
/// left), takes every page off the stage and gives the applet keyboard
/// focus. Its view is made once and kept while hidden, so the page keeps its
/// state. `from_page`: the keyboard was in a page, so it goes back there
/// when the person leaves; otherwise it goes back to the chrome.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_open(
    caller: WebviewWindow,
    name: String,
    rect: AppletRect,
    from_page: bool,
) -> AppletDone {
    if !authorize(&caller, CallerPolicy::Main, "applet_open") {
        return refused_done(rules::REFUSED);
    }
    if let Err(message) = rules::check_name(&name) {
        return refused_done(message);
    }
    #[cfg(target_os = "macos")]
    {
        view::open(&caller, name, rect, from_page).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (rect, from_page);
        refused_done(NOT_HERE)
    }
}

/// Moves the applet that shows to `rect`. False when none shows.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_set_rect(caller: WebviewWindow, rect: AppletRect) -> bool {
    if !authorize(&caller, CallerPolicy::Main, "applet_set_rect") {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        view::set_rect(&caller, rect).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = rect;
        false
    }
}

/// Hides the applet that shows, puts the pages back on the stage and gives
/// the keyboard back to where it was. The view stays, so the applet opens
/// again as it was. The chrome hears `applet.left` as a UI command, as it
/// does when the person leaves by the menu.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_leave(caller: WebviewWindow) -> bool {
    if !authorize(&caller, CallerPolicy::Main, "applet_leave") {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        view::leave(caller.app_handle()).await
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// Removes applet `name`, every file it kept here and the keys of its
/// outside connections. The chrome asks first.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_remove(caller: WebviewWindow, name: String) -> AppletDone {
    if !authorize(&caller, CallerPolicy::Main, "applet_remove") {
        return refused_done(rules::REFUSED);
    }
    if let Err(message) = rules::check_name(&name) {
        return refused_done(message);
    }
    #[cfg(target_os = "macos")]
    {
        hub::remove(caller.app_handle(), name).await
    }
    #[cfg(not(target_os = "macos"))]
    refused_done(NOT_HERE)
}

/// Applet `name`'s outside AI connections: names and bases, never a key.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_connections_list(
    caller: WebviewWindow,
    name: String,
) -> AppletConnections {
    if !authorize(&caller, CallerPolicy::Main, "applet_connections_list") {
        return refused_connections(rules::REFUSED);
    }
    if let Err(message) = rules::check_name(&name) {
        return refused_connections(message);
    }
    #[cfg(target_os = "macos")]
    {
        let app = caller.app_handle().clone();
        blocking_connections(move || hub::connections_list(&app, &name)).await
    }
    #[cfg(not(target_os = "macos"))]
    refused_connections(NOT_HERE)
}

/// Adds or changes connection `name` of `applet`. `key` may be left out to
/// keep the present one, unless the server changes.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_connection_save(
    caller: WebviewWindow,
    applet: String,
    name: String,
    base: String,
    key: Option<String>,
) -> AppletConnections {
    if !authorize(&caller, CallerPolicy::Main, "applet_connection_save") {
        return refused_connections(rules::REFUSED);
    }
    if let Err(message) = rules::check_connection(&applet, &name, &base, key.as_deref()) {
        return refused_connections(message);
    }
    #[cfg(target_os = "macos")]
    {
        let app = caller.app_handle().clone();
        blocking_connections(move || {
            hub::connection_save(&app, &applet, &name, &base, key.as_deref())
        })
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (base, key);
        refused_connections(NOT_HERE)
    }
}

/// Removes connection `name` of `applet` and its key.
#[tauri::command]
#[specta::specta]
pub(crate) async fn applet_connection_remove(
    caller: WebviewWindow,
    applet: String,
    name: String,
) -> AppletConnections {
    if !authorize(&caller, CallerPolicy::Main, "applet_connection_remove") {
        return refused_connections(rules::REFUSED);
    }
    if let Err(message) = rules::check_name(&applet).and_then(|()| rules::check_short(&name)) {
        return refused_connections(message);
    }
    #[cfg(target_os = "macos")]
    {
        let app = caller.app_handle().clone();
        blocking_connections(move || hub::connection_remove(&app, &applet, &name)).await
    }
    #[cfg(not(target_os = "macos"))]
    refused_connections(NOT_HERE)
}

/// Runs a connections change off the async runtime: the Keychain can wait.
#[cfg(target_os = "macos")]
async fn blocking_connections(
    work: impl FnOnce() -> Result<Vec<AppletConnection>, String> + Send + 'static,
) -> AppletConnections {
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(Ok(connections)) => AppletConnections::List { connections },
        Ok(Err(message)) => refused_connections(message),
        Err(_) => refused_connections(rules::FAILED),
    }
}
