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
//!
//! Or it stands beside the pages: the shell splits the content region and
//! its watch tells this module where the applet's strip is after each
//! layout that moves it. The view goes under the chrome's bar at the top of
//! the strip, and the chrome hears where the bar and the divider are.
//! "Switch Between Applet and Page" (F6) moves the keyboard between the two.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use objc2_web_kit::WKWebView;
use tauri::{AppHandle, Manager, WebviewWindow};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebViewBuilder, WebViewBuilderExtDarwin,
    WebViewBuilderExtMacos, WebViewExtDarwin, WebViewExtMacOS,
};
use zephium_applet::{calls, APPLET_SCHEME};

use super::rules::{AppletRect, Claim, Crash, Show, ViewBook, SIDE_RATIO};
use super::stage::Saved;
use super::{door, hub, menu, upload, AppletDone, AppletPlace, AppletSideView};

/// Where a view made before its first place waits, hidden.
const HIDDEN_BOUNDS: Rect = Rect {
    position: wry::dpi::Position::Logical(LogicalPosition { x: 0.0, y: 0.0 }),
    size: wry::dpi::Size::Logical(LogicalSize {
        width: 1.0,
        height: 1.0,
    }),
};

/// How long a command waits for the main thread.
const MAIN_WAIT: Duration = Duration::from_secs(10);

/// The UI command the chrome hears when an applet leaves the window.
const LEFT: &str = "applet.left";
/// The event the chrome hears when the applet beside the pages moves, with
/// its `AppletSideView`, or null when none stands there.
const SIDE_EVENT: &str = "zephium:applet-side";
/// How long a divider must rest before its place is kept.
const KEEP_AFTER_MOVE: Duration = Duration::from_millis(400);

thread_local! {
    static VIEWS: RefCell<HashMap<String, wry::WebView>> = RefCell::new(HashMap::new());
    static BOOK: RefCell<ViewBook> = RefCell::new(ViewBook::default());
    /// The keyboard was in a page when the shown applet opened.
    static FROM_PAGE: Cell<bool> = const { Cell::new(false) };
    /// The shown applet stands beside the pages: at the right edge when
    /// true, and its share. None: it holds the whole window.
    static BESIDE: Cell<Option<(bool, f64)>> = const { Cell::new(None) };
    /// The shown applet beside the pages waits for its first place before
    /// it shows.
    static AWAITING: Cell<bool> = const { Cell::new(false) };
    /// The shown applet beside the pages is hidden while the shell gives it
    /// no place: a chrome overlay (a menu, a sheet, the focus cover) is up.
    /// It shows again, without the keyboard, with its next place.
    static STEPPED_AWAY: Cell<bool> = const { Cell::new(false) };
}

/// The stage to keep next; one writer at a time writes the newest.
static KEPT: Mutex<Option<Saved>> = Mutex::new(None);
/// Bumped by each stage to keep; a late write of an older one is skipped.
static KEPT_SERIAL: AtomicU64 = AtomicU64::new(0);

/// Where the shell last laid an applet beside the pages out, and its rule
/// from a divider's place to the applet's share.
struct Placed {
    view: AppletSideView,
    ratio_at: Box<dyn Fn(f64) -> f64 + Send>,
}

static PLACED: Mutex<Option<Placed>> = Mutex::new(None);
/// The shell holds this module's watch.
static WATCHING: AtomicBool = AtomicBool::new(false);
/// The share each applet last stood beside the pages at, this run.
static RATIOS: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Keeps `saved` in the applet folder, off the async runtime.
fn keep(app: &AppHandle, saved: Saved) {
    keep_after(app, saved, Duration::ZERO);
}

/// Keeps `saved` once `rest` has passed with no newer stage to keep: a
/// divider being dragged writes its place once it rests.
fn keep_after(app: &AppHandle, saved: Saved, rest: Duration) {
    let Some(dir) = hub::folder(app) else {
        return;
    };
    *lock(&KEPT) = Some(saved);
    let serial = KEPT_SERIAL.fetch_add(1, Ordering::AcqRel) + 1;
    tauri::async_runtime::spawn_blocking(move || {
        if !rest.is_zero() {
            std::thread::sleep(rest);
            if KEPT_SERIAL.load(Ordering::Acquire) != serial {
                return;
            }
        }
        let newest = lock(&KEPT);
        if let Some(saved) = newest.as_ref() {
            if let Err(error) = saved.write(&dir) {
                eprintln!("applets: the applet stage was not kept: {error}");
            }
        }
    });
}

/// Hands the shell a stage command: pages leave or come back to the stage.
fn stage(app: &AppHandle, command: zephium_app::Command) -> bool {
    let sent = app
        .try_state::<zephium_app::Handle>()
        .is_some_and(|shell| shell.dispatch(command));
    if !sent {
        eprintln!("applets: the shell did not take the applet stage");
    }
    sent
}

/// Gives the shell this module's watch for an applet beside the pages,
/// once. It runs on the shell's thread: it keeps the place and queues the
/// rest for the main thread.
fn watch_side(app: &AppHandle) {
    if WATCHING.swap(true, Ordering::AcqRel) {
        return;
    }
    let ear = app.clone();
    let watch = zephium_app::Command::applet_place_watch(move |placement| {
        let placed = placement.and_then(|p| {
            let strip = AppletRect {
                x: p.applet.x,
                y: p.applet.y,
                width: p.applet.width,
                height: p.applet.height,
            };
            let (bar, view) = strip.under_bar()?;
            let divider = p.divider.map(|d| AppletRect {
                x: d.x,
                y: d.y,
                width: d.width,
                height: d.height,
            });
            Some(Placed {
                view: AppletSideView {
                    bar,
                    view,
                    divider,
                    ratio: p.ratio,
                    share: p.share,
                    right: p.right,
                },
                ratio_at: Box::new(move |x| p.ratio_at(x)),
            })
        });
        *lock(&PLACED) = placed;
        hub::on_main(&ear, follow);
    });
    if !stage(app, watch) {
        WATCHING.store(false, Ordering::Release);
    }
}

/// The share applet `name` stands beside the pages at: the one this run
/// last used, else the kept one, else the default.
fn ratio_of(app: &AppHandle, name: &str) -> f64 {
    let this_run = lock(&RATIOS)
        .iter()
        .find(|(applet, _)| applet == name)
        .map(|(_, ratio)| *ratio);
    this_run
        .or_else(|| hub::folder(app).and_then(|dir| Saved::read(&dir).beside(name).map(|(_, r)| r)))
        .unwrap_or(SIDE_RATIO)
}

fn note_ratio(name: &str, ratio: f64) {
    let mut ratios = lock(&RATIOS);
    ratios.retain(|(applet, _)| applet != name);
    ratios.push((name.to_owned(), ratio));
}

/// Where the shown applet stands now. On the main thread.
fn place_now() -> AppletPlace {
    if BOOK.with_borrow(|book| book.shown().is_none()) {
        return AppletPlace::None;
    }
    match BESIDE.get() {
        None => AppletPlace::Whole,
        Some(_) => AppletPlace::Beside {
            view: lock(&PLACED).as_ref().map(|placed| placed.view),
        },
    }
}

/// Tells the chrome where the applet beside the pages stands, or that
/// none does. On the main thread.
fn tell_chrome(app: &AppHandle) {
    let view = match place_now() {
        AppletPlace::Beside { view } => view,
        AppletPlace::None | AppletPlace::Whole => None,
    };
    crate::emit_to_privileged(app, crate::MAIN_LABEL, SIDE_EVENT, &view);
}

/// The shell laid the applet beside the pages out again: its view goes
/// under the bar, and shows if it waited for its first place. On the main
/// thread.
fn follow(app: &AppHandle) {
    let place = lock(&PLACED).as_ref().map(|placed| placed.view);
    let shown = BOOK.with_borrow(|book| book.shown().map(str::to_owned));
    match (BESIDE.get(), shown, place) {
        (Some((right, _)), Some(name), Some(place)) => {
            BESIDE.set(Some((right, place.ratio)));
            note_ratio(&name, place.ratio);
            let bounds = app
                .get_webview_window(crate::MAIN_LABEL)
                .and_then(|main| placed(&main, place.view));
            VIEWS.with_borrow(|views| {
                if let (Some(view), Some(bounds)) = (views.get(&name), bounds) {
                    if let Err(error) = view.set_bounds(bounds) {
                        eprintln!("applets: the applet view was not placed: {error}");
                    }
                    if AWAITING.replace(false) {
                        STEPPED_AWAY.set(false);
                        let _ = view.set_visible(true);
                        let _ = view.focus();
                    } else if STEPPED_AWAY.replace(false) {
                        let _ = view.set_visible(true);
                    }
                }
            });
        }
        // Beside the pages with no place: a chrome overlay is up, so the
        // view steps away and nothing native covers the overlay.
        (Some(_), Some(name), None) if !AWAITING.get() => {
            VIEWS.with_borrow(|views| {
                if let Some(view) = views.get(&name) {
                    let _ = view.set_visible(false);
                    STEPPED_AWAY.set(true);
                }
            });
        }
        _ => {}
    }
    tell_chrome(app);
}

/// Whether the keyboard is in `view`'s page. On the main thread.
fn has_keyboard(view: &wry::WebView) -> bool {
    let page = view.webview();
    let Some(window) = page.window() else {
        return false;
    };
    let Some(responder) = window.firstResponder() else {
        return false;
    };
    let page_view: &NSView = &page;
    responder
        .downcast_ref::<NSView>()
        .is_some_and(|inner| inner.isDescendantOf(page_view))
}

/// Moves the keyboard between the applet beside the pages and the page in
/// front: from the applet to the page, from anywhere else to the applet.
/// On the main thread.
pub(super) fn switch_keyboard(app: &AppHandle) {
    let (Some((right, ratio)), Some(name)) = (
        BESIDE.get(),
        BOOK.with_borrow(|book| book.shown().map(str::to_owned)),
    ) else {
        return;
    };
    let in_applet = VIEWS.with_borrow(|views| views.get(&name).is_some_and(has_keyboard));
    if in_applet {
        // The chrome takes the keyboard first, so it never stays in the
        // applet when no page shows (a bare New Tab); a page that shows
        // takes it from the chrome once the shell focuses it.
        focus_chrome(app);
        stage(
            app,
            zephium_app::Command::applet_stage_side(right, ratio, true),
        );
    } else {
        VIEWS.with_borrow(|views| {
            if let Some(view) = views.get(&name) {
                let _ = view.focus();
            }
        });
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
    let upload_name = name.to_owned();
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
        .with_file_upload_handler(move |view, request, responder| {
            let shows = BOOK.with_borrow(|book| book.shown() == Some(upload_name.as_str()));
            upload::present(&upload_name, shows, view, request, responder);
        })
        .with_on_page_load_handler(move |event, url| match event {
            // wry reports `Started` at WebKit's commit of a new main-frame
            // document.
            PageLoadEvent::Started => {
                // A picker the old document opened never answers the new one.
                upload::cancel(&load_name);
                door::document_changed(&load_app, &load_name, &url);
            }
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

/// Shows applet `name` and gives it focus: over `rect`, or beside the
/// pages where the shell last laid it out (or, before its first place,
/// once that comes). On the main thread.
fn show(
    app: &AppHandle,
    window: &WebviewWindow,
    name: &str,
    rect: AppletRect,
    beside: bool,
) -> AppletDone {
    let refused = |message: &str| AppletDone::Refused {
        message: message.into(),
    };
    let bounds = if beside {
        lock(&PLACED)
            .as_ref()
            .and_then(|placed_now| placed(window, placed_now.view.view))
    } else {
        let Some(bounds) = placed(window, rect) else {
            return refused("there is no room in the window for the applet");
        };
        Some(bounds)
    };
    let (plan, hide) = BOOK.with_borrow_mut(|book| book.open(name));
    VIEWS.with_borrow_mut(|views| {
        if let Some(view) = hide.as_ref().and_then(|hidden| views.get(hidden)) {
            let _ = view.set_visible(false);
        }
        match plan {
            Show::Make => match make(app, window, name, bounds.unwrap_or(HIDDEN_BOUNDS)) {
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
        let Some(bounds) = bounds else {
            // Beside the pages with no place yet: it shows with its first.
            AWAITING.set(true);
            return AppletDone::Done;
        };
        AWAITING.set(false);
        STEPPED_AWAY.set(false);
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
    beside: Option<bool>,
) -> AppletDone {
    let app = caller.app_handle().clone();
    if !hub::is_paired(&app, &name) {
        return AppletDone::Refused {
            message: "this applet is not added".into(),
        };
    }
    let side = beside.map(|right| (right, ratio_of(&app, &name)));
    match side {
        Some((right, ratio)) => {
            watch_side(&app);
            stage(
                &app,
                zephium_app::Command::applet_stage_side(right, ratio, false),
            );
        }
        // Pages leave the stage first, so none shows beside the applet.
        None => {
            stage(&app, zephium_app::Command::applet_stage_whole());
        }
    }
    let window = caller.clone();
    let kept = name.clone();
    let shown = on_main_or_never(&app, move |app| {
        let first = BOOK.with_borrow(|book| book.shown().is_none());
        let was = BESIDE.replace(side);
        let done = show(app, &window, &name, rect, side.is_some());
        let any = BOOK.with_borrow(|book| book.shown().is_some());
        if done == AppletDone::Done {
            if first {
                FROM_PAGE.set(from_page);
            }
        } else {
            BESIDE.set(if any { was } else { None });
        }
        menu::offer_back(app, any);
        menu::offer_switch(app, any && BESIDE.get().is_some());
        tell_chrome(app);
        (done, any, FROM_PAGE.get(), BESIDE.get())
    })
    .await;
    match shown {
        Some((AppletDone::Done, _, _, _)) => {
            keep(
                &app,
                side.map_or_else(
                    || Saved::whole(&kept),
                    |(right, ratio)| Saved::side(&kept, right, ratio),
                ),
            );
            AppletDone::Done
        }
        Some((refused, any, back, still)) => {
            if !any {
                stage(&app, zephium_app::Command::applet_stage_none(back));
            } else if still != side {
                // The applet that still shows keeps the stage it had.
                stage(
                    &app,
                    match still {
                        Some((right, ratio)) => {
                            zephium_app::Command::applet_stage_side(right, ratio, false)
                        }
                        None => zephium_app::Command::applet_stage_whole(),
                    },
                );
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

pub(super) async fn set_rect(caller: &WebviewWindow, rect: AppletRect) -> AppletPlace {
    let window = caller.clone();
    on_main_or_never(caller.app_handle(), move |app| {
        let Some(name) = BOOK.with_borrow(|book| book.shown().map(str::to_owned)) else {
            return AppletPlace::None;
        };
        if let Some((right, _)) = BESIDE.get() {
            move_divider(app, &name, right, rect);
            return place_now();
        }
        if let Some(bounds) = placed(&window, rect) {
            VIEWS.with_borrow(|views| {
                if let Some(view) = views.get(&name) {
                    let _ = view.set_bounds(bounds);
                }
            });
        }
        AppletPlace::Whole
    })
    .await
    .unwrap_or(AppletPlace::None)
}

/// The person asks for `rect` as the strip of applet `name` beside the
/// pages: the divider goes to its inner edge, and the shell holds the share
/// within bounds. On the main thread.
fn move_divider(app: &AppHandle, name: &str, right: bool, rect: AppletRect) {
    let ratio = {
        let placed_now = lock(&PLACED);
        let Some(placed_now) = placed_now.as_ref() else {
            return;
        };
        // A narrow window shows no divider: there is nothing to move.
        let Some(divider) = placed_now.view.divider else {
            return;
        };
        let half_gap = divider.width / 2.0;
        let middle = if right {
            rect.x - half_gap
        } else {
            rect.x + rect.width + half_gap
        };
        if !middle.is_finite() {
            return;
        }
        (placed_now.ratio_at)(middle)
    };
    BESIDE.set(Some((right, ratio)));
    note_ratio(name, ratio);
    stage(
        app,
        zephium_app::Command::applet_stage_side(right, ratio, false),
    );
    keep_after(app, Saved::side(name, right, ratio), KEEP_AFTER_MOVE);
}

/// After the shown applet's view is hidden, on the main thread: the menu
/// item goes and, unless a page takes the keyboard back, the chrome takes
/// it. Returns whether a page takes it.
fn hidden(app: &AppHandle) -> bool {
    menu::offer_back(app, false);
    menu::offer_switch(app, false);
    BESIDE.set(None);
    AWAITING.set(false);
    STEPPED_AWAY.set(false);
    upload::cancel_all();
    tell_chrome(app);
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
        upload::cancel(&name);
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
