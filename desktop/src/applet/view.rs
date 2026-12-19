//! The applet views on the Mac: one raw WKWebView per opened applet, made by
//! wry as a child of the main window's content view. It is neither a Tauri
//! webview (so `navigation_lock` is not involved) nor an engine page view
//! (so the engine's construction is untouched): it serves only
//! `applet://<name>/` from the kept copy, admits navigation only by the
//! shared rule and only to its own applet, takes the door script in its main
//! frame alone, denies new windows, and loads its page again when WebKit's
//! page process goes away. One applet shows at a time; a hidden one keeps
//! its view, so the page keeps its state. Views live on the main thread.
//!
//! A shown applet holds the whole window: the shell takes every page off the
//! stage while it shows, "Back to Browser" is in the View menu, and the
//! stage is kept in the applet folder so the applet opens again at launch.
//! Leaving gives the keyboard back to the page or the chrome, wherever it
//! was when the applet opened.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_web_kit::WKWebView;
use tauri::{AppHandle, Manager, WebviewWindow};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebViewBuilder, WebViewBuilderExtDarwin,
    WebViewExtDarwin,
};
use zephium_applet::{calls, APPLET_SCHEME};

use super::rules::{AppletRect, Claim, Crash, Show, ViewBook};
use super::stage::Saved;
use super::{door, hub, menu, AppletDone};

/// How long a command waits for the main thread.
const MAIN_WAIT: Duration = Duration::from_secs(10);

/// The UI command the chrome hears when an applet leaves the window.
const LEFT: &str = "applet.left";

thread_local! {
    static VIEWS: RefCell<HashMap<String, wry::WebView>> = RefCell::new(HashMap::new());
    static BOOK: RefCell<ViewBook> = RefCell::new(ViewBook::default());
    /// The keyboard was in a page when the shown applet opened.
    static FROM_PAGE: Cell<bool> = const { Cell::new(false) };
}

/// The stage to keep next; one writer at a time writes the newest.
static KEPT: Mutex<Option<Saved>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Keeps `saved` in the applet folder, off the async runtime.
fn keep(app: &AppHandle, saved: Saved) {
    let Some(dir) = hub::folder(app) else {
        return;
    };
    *lock(&KEPT) = Some(saved);
    tauri::async_runtime::spawn_blocking(move || {
        let newest = lock(&KEPT);
        if let Some(saved) = newest.as_ref() {
            if let Err(error) = saved.write(&dir) {
                eprintln!("applets: the applet stage was not kept: {error}");
            }
        }
    });
}

/// Hands the shell a stage command: pages leave or come back to the stage.
fn stage(app: &AppHandle, command: zephium_app::Command) {
    let sent = app
        .try_state::<zephium_app::Handle>()
        .is_some_and(|shell| shell.dispatch(command));
    if !sent {
        eprintln!("applets: the shell did not take the applet stage");
    }
}

/// Gives the chrome's page the keyboard. On the main thread.
fn focus_chrome(app: &AppHandle) {
    let Some(main) = app.get_webview_window(crate::MAIN_LABEL) else {
        return;
    };
    let _ = main.with_webview(|webview| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: Tauri supplies a live WKWebView pointer for the duration of
        // this main-thread callback.
        let page: &WKWebView = unsafe { &*webview.inner().cast() };
        if let Some(window) = page.window() {
            window.makeFirstResponder(Some(page));
        }
    });
}

fn address(name: &str) -> String {
    format!("{APPLET_SCHEME}://{name}/")
}

/// Runs `work` on the main thread and hands back its answer, or `None` when
/// the main thread did not take it in time.
async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce(&AppHandle) -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    hub::on_main(app, move |app| {
        let _ = tx.send(work(app));
    });
    tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(MAIN_WAIT).ok())
        .await
        .ok()
        .flatten()
}

/// [`on_main`], but work the command gave up on never runs late: once the
/// wait is over, it either ran (and its answer is waited for) or never
/// will. For work whose late run would leave the window wrong: an open
/// shown after the chrome heard it failed, a leave after it heard none.
async fn on_main_or_never<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce(&AppHandle) -> T + Send + 'static,
) -> Option<T> {
    let claim = Arc::new(Claim::default());
    let (tx, rx) = mpsc::channel();
    let main_claim = claim.clone();
    hub::on_main(app, move |app| {
        if main_claim.take() {
            let _ = tx.send(work(app));
        }
    });
    tauri::async_runtime::spawn_blocking(move || match rx.recv_timeout(MAIN_WAIT) {
        Ok(answer) => Some(answer),
        Err(_) if claim.drop_unless_taken() => None,
        // It is running now: its answer comes.
        Err(_) => rx.recv().ok(),
    })
    .await
    .ok()
    .flatten()
}

/// `rect` inside `window`, as wry places a child view.
fn placed(window: &WebviewWindow, rect: AppletRect) -> Option<Rect> {
    let scale = window.scale_factor().ok()?;
    let size = window.inner_size().ok()?.to_logical::<f64>(scale);
    let inside = rect.inside(size.width, size.height)?;
    Some(Rect {
        position: LogicalPosition::new(inside.x, inside.y).into(),
        size: LogicalSize::new(inside.width, inside.height).into(),
    })
}

/// Loads applet `name`'s start page in `view`: the app's own load, so its
/// navigation is admitted.
fn load(view: &wry::WebView, name: &str) {
    let url = address(name);
    door::expect_load(name, &url);
    if let Err(error) = view.load_url(&url) {
        eprintln!("applets: the applet page was not loaded: {error}");
    }
}

/// The page process of `name`'s view went away. On the main thread.
fn crashed(app: &AppHandle, name: &str) {
    door::document_gone(app, name);
    let Ok(Some(plan)) =
        BOOK.try_with(|book| book.try_borrow_mut().ok().and_then(|mut b| b.crashed(name)))
    else {
        return;
    };
    match plan {
        Crash::ReloadNow => {
            let _ = VIEWS.try_with(|views| {
                if let Some(view) = views.try_borrow().ok().as_ref().and_then(|v| v.get(name)) {
                    load(view, name);
                }
            });
        }
        Crash::ReloadLater => {}
        Crash::GiveUp => {
            eprintln!("applets: the applet {name} stopped three times in a row; it loads when opened again");
        }
    }
}

/// Makes the view of `name`, hidden, at `bounds`, with its door.
fn make(
    app: &AppHandle,
    window: &WebviewWindow,
    name: &str,
    bounds: Rect,
) -> Result<wry::WebView, String> {
    let mtm = objc2::MainThreadMarker::new().ok_or("not on the main thread")?;
    // A store of its own for this applet and server: none of a browsing
    // profile's cookies or storage, none of the chrome's, and none another
    // server's page of the same name kept.
    let origin = hub::origin(app, name).ok_or("this applet is not added")?;
    let store = zephium_applet::store_id(name, &origin);
    let (policy_app, policy_name) = (app.clone(), name.to_owned());
    let (load_app, load_name) = (app.clone(), name.to_owned());
    let (crash_app, crash_name) = (app.clone(), name.to_owned());
    let view = WebViewBuilder::new()
        .with_data_store_identifier(store)
        .with_initialization_script_for_main_only(calls::door_script(), true)
        .with_asynchronous_custom_protocol(
            APPLET_SCHEME.into(),
            hub::scheme_handler(app.clone(), name.to_owned()),
        )
        .with_apple_navigation_action_handler(move |url, action| {
            hub::admits(&policy_app, &policy_name, &url, &action)
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_on_page_load_handler(move |event, url| match event {
            // wry reports `Started` at WebKit's commit of a new main-frame
            // document.
            PageLoadEvent::Started => door::document_changed(&load_app, &load_name, &url),
            PageLoadEvent::Finished => {
                let _ = BOOK.try_with(|book| {
                    if let Ok(mut book) = book.try_borrow_mut() {
                        book.loaded(&load_name);
                    }
                });
            }
        })
        .with_on_web_content_process_terminate_handler(move || crashed(&crash_app, &crash_name))
        .with_accept_first_mouse(true)
        .with_visible(false)
        .with_bounds(bounds)
        .build_as_child(window)
        .map_err(|error| format!("the applet view was not made: {error}"))?;
    door::attach(mtm, app, name, &view);
    Ok(view)
}

/// Shows applet `name` at `rect` and gives it focus. On the main thread.
fn show(app: &AppHandle, window: &WebviewWindow, name: &str, rect: AppletRect) -> AppletDone {
    let refused = |message: &str| AppletDone::Refused {
        message: message.into(),
    };
    let Some(bounds) = placed(window, rect) else {
        return refused("there is no room in the window for the applet");
    };
    let (plan, hide) = BOOK.with_borrow_mut(|book| book.open(name));
    VIEWS.with_borrow_mut(|views| {
        if let Some(view) = hide.as_ref().and_then(|hidden| views.get(hidden)) {
            let _ = view.set_visible(false);
        }
        match plan {
            Show::Make => match make(app, window, name, bounds) {
                Ok(view) => {
                    views.insert(name.to_owned(), view);
                }
                Err(message) => {
                    BOOK.with_borrow_mut(|book| book.not_made(name));
                    return AppletDone::Refused { message };
                }
            },
            Show::Reload | Show::Keep => {}
        }
        let Some(view) = views.get(name) else {
            return refused("the applet view is gone");
        };
        if plan != Show::Keep {
            load(view, name);
        }
        if let Err(error) = view.set_bounds(bounds) {
            eprintln!("applets: the applet view was not placed: {error}");
        }
        let _ = view.set_visible(true);
        let _ = view.focus();
        AppletDone::Done
    })
}

pub(super) async fn open(
    caller: &WebviewWindow,
    name: String,
    rect: AppletRect,
    from_page: bool,
) -> AppletDone {
    let app = caller.app_handle().clone();
    if !hub::is_paired(&app, &name) {
        return AppletDone::Refused {
            message: "this applet is not added".into(),
        };
    }
    // Pages leave the stage first, so none shows beside the applet.
    stage(&app, zephium_app::Command::applet_stage_whole());
    let window = caller.clone();
    let kept = name.clone();
    let shown = on_main_or_never(&app, move |app| {
        let first = BOOK.with_borrow(|book| book.shown().is_none());
        let done = show(app, &window, &name, rect);
        let any = BOOK.with_borrow(|book| book.shown().is_some());
        if first && done == AppletDone::Done {
            FROM_PAGE.set(from_page);
        }
        menu::offer_back(app, any);
        (done, any, FROM_PAGE.get())
    })
    .await;
    match shown {
        Some((AppletDone::Done, _, _)) => {
            keep(&app, Saved::whole(&kept));
            AppletDone::Done
        }
        Some((refused, any, back)) => {
            if !any {
                stage(&app, zephium_app::Command::applet_stage_none(back));
            }
            refused
        }
        None => {
            stage(&app, zephium_app::Command::applet_stage_none(from_page));
            AppletDone::Refused {
                message: super::rules::FAILED.into(),
            }
        }
    }
}

pub(super) async fn set_rect(caller: &WebviewWindow, rect: AppletRect) -> bool {
    let window = caller.clone();
    on_main_or_never(caller.app_handle(), move |_| {
        let Some(bounds) = placed(&window, rect) else {
            return false;
        };
        let Some(name) = BOOK.with_borrow(|book| book.shown().map(str::to_owned)) else {
            return false;
        };
        VIEWS.with_borrow(|views| {
            views
                .get(&name)
                .is_some_and(|view| view.set_bounds(bounds).is_ok())
        })
    })
    .await
    .unwrap_or(false)
}

/// After the shown applet's view is hidden, on the main thread: the menu
/// item goes and, unless a page takes the keyboard back, the chrome takes
/// it. Returns whether a page takes it.
fn hidden(app: &AppHandle) -> bool {
    menu::offer_back(app, false);
    let to_page = FROM_PAGE.replace(false);
    if !to_page {
        focus_chrome(app);
    }
    to_page
}

/// The pages are back: the shell lays them out (and gives the page the
/// keyboard), the stage is kept closed and the chrome hears it.
fn left(app: &AppHandle, to_page: bool) {
    stage(app, zephium_app::Command::applet_stage_none(to_page));
    keep(app, Saved::closed());
    crate::emit_ui_command(app, LEFT);
}

pub(super) async fn leave(app: &AppHandle) -> bool {
    let to_page = on_main_or_never(app, |app| {
        let name = BOOK.with_borrow_mut(ViewBook::leave)?;
        VIEWS.with_borrow(|views| {
            if let Some(view) = views.get(&name) {
                let _ = view.set_visible(false);
            }
        });
        Some(hidden(app))
    })
    .await
    .flatten();
    match to_page {
        Some(to_page) => {
            left(app, to_page);
            true
        }
        None => false,
    }
}

/// The view of `name` goes, if it has one: before its applet is removed.
pub(super) async fn forget(app: &AppHandle, name: &str) {
    let name = name.to_owned();
    let to_page = on_main(app, move |app| {
        let shown = BOOK.with_borrow(|book| book.shown() == Some(name.as_str()));
        BOOK.with_borrow_mut(|book| book.remove(&name));
        door::detach(app, &name);
        let view = VIEWS.with_borrow_mut(|views| views.remove(&name));
        if let Some(view) = view {
            let _ = view.set_visible(false);
            drop(view);
        }
        shown.then(|| hidden(app))
    })
    .await
    .flatten();
    if let Some(to_page) = to_page {
        left(app, to_page);
    }
}

/// Removes the page storage applet `name` kept while paired with
/// `origin`: after its view is gone. A store WebKit still holds is left,
/// and said in the log; a new server's page never reads it anyway.
pub(super) fn drop_store(app: &AppHandle, name: &str, origin: &str) {
    let store = zephium_applet::store_id(name, origin);
    let name = name.to_owned();
    hub::on_main(app, move |_| {
        wry::WebView::remove_data_store(&store, move |removed| {
            if let Err(error) = removed {
                eprintln!("applets: the page storage of {name} was not removed: {error}");
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_applet_view_loads_only_its_own_address() {
        assert_eq!(address("lara"), "applet://lara/");
        assert_eq!(
            zephium_applet::applet_name_of(&address("lara")).as_deref(),
            Some("lara")
        );
    }
}
