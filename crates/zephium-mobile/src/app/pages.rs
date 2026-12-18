//! Page views: one raw wry child WKWebView per tab, added to the window's
//! UIKit view above the chrome. They carry no IPC handler, so a remote page
//! never reaches the Tauri bridge.
//!
//! A tab gets its view the first time it is shown. UIKit views live on the
//! main thread, so every function here posts its work there and keeps the
//! views in a main-thread-local map.

use std::cell::RefCell;
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDictionary, NSString, NSURL};
use objc2_ui_kit::{UIApplication, UIViewAutoresizing};
use objc2_web_kit::WKContentRuleList;
use tauri::{AppHandle, Manager};
use wry::{
    AppleNavigationAction, AppleNavigationType, NavigationFailure, PageLoadEvent, WebViewBuilder,
    WebViewExtIOS, WryWebView,
};

use super::observer::PageObserver;
use super::ui::{self, PageUiDelegate};
use super::{emit_state, ops, Shared, MAIN_WINDOW};
use super::{pencil, pencil_page};
use crate::layout::Layout;
use crate::model::NEW_TAB_URL;
use crate::pencil_event::{support_script, PENCIL_TEST_HTML, PENCIL_TEST_URL};

struct Page {
    // Dropped first: it stops observing while the view is still alive.
    observer: Retained<PageObserver>,
    /// The view holds its UI delegate weakly; this keeps it alive.
    _ui: Retained<PageUiDelegate>,
    view: wry::WebView,
}

#[derive(Default)]
struct Pages {
    views: HashMap<String, Page>,
    /// `None` until the chrome reports its first layout; pages stay hidden.
    layout: Option<Layout>,
    rules: Option<Retained<WKContentRuleList>>,
    blocking: bool,
}

thread_local! {
    static PAGES: RefCell<Pages> = RefCell::new(Pages::default());
}

/// One step a page takes in its own history or loading.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PageAction {
    Back,
    Forward,
    Reload,
    Stop,
}

pub(crate) fn on_main(app: &AppHandle, work: impl FnOnce(&AppHandle) + Send + 'static) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || work(&handle)) {
        eprintln!("zephium-mobile: main-thread work not queued: {error}");
    }
}

fn blank(url: &str) -> bool {
    url.is_empty() || url == NEW_TAB_URL
}

/// Schemes a page view loads itself; any other goes to the system.
fn web_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "about" | "data" | "blob")
}

/// Hands an address of another scheme (mail, phone, maps, an app) to iOS.
pub(crate) fn open_external(url: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return;
    };
    let options = NSDictionary::new();
    // SAFETY: an empty options dictionary and no completion block are what
    // the method documents as defaults; on the main thread.
    unsafe {
        UIApplication::sharedApplication(mtm)
            .openURL_options_completionHandler(&url, &options, None);
    }
}

/// What a page may navigate to: web addresses in place; a link that asks for
/// a new window opens a tab; a tapped link of another scheme goes to iOS,
/// except a pairing link: a page must not open the app's own pairing dialog.
fn navigation_policy(
    app: &AppHandle,
    id: &str,
    private: bool,
    url: String,
    action: AppleNavigationAction,
) -> bool {
    let scheme = url
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase())
        .unwrap_or_default();
    if crate::pairing::is_pairing_scheme(&scheme) || crate::applet::link::is_pair_scheme(&scheme) {
        return false;
    }
    if scheme == crate::applet::APPLET_SCHEME {
        return super::applet_host::admits(app, id, &url, &action);
    }
    if web_scheme(&scheme) {
        let web = matches!(scheme.as_str(), "http" | "https");
        if action.target_is_main_frame.is_none() && web {
            on_main(app, move |app| {
                if let Err(error) = ops::open_tab(app, Some(&url), private) {
                    eprintln!("zephium-mobile: new-window tab not opened: {error}");
                }
            });
            return false;
        }
        return true;
    }
    let tapped = matches!(
        action.navigation_type,
        AppleNavigationType::LinkActivated | AppleNavigationType::FormSubmitted
    );
    if tapped && action.target_is_main_frame != Some(false) {
        open_external(&url);
    }
    false
}

/// A main-frame navigation to the test page's address. The app's own load
/// passes. WebKit would fetch the address for a reload or a step through
/// history, and it never resolves, so the app loads the page again instead.
/// A page's link or form does not reach it.
fn test_page_policy(app: &AppHandle, id: &str, action: &AppleNavigationAction) -> bool {
    match action.navigation_type {
        AppleNavigationType::Other => true,
        AppleNavigationType::Reload | AppleNavigationType::BackForward => {
            let id = id.to_owned();
            on_main(app, move |_| {
                PAGES.with_borrow(|pages| {
                    if let Some(page) = pages.views.get(&id) {
                        load(&page.view, &id, PENCIL_TEST_URL);
                    }
                });
            });
            false
        }
        _ => false,
    }
}

/// What a person is told when a page did not load.
fn failure_text(failure: NavigationFailure) -> &'static str {
    match failure {
        NavigationFailure::Offline => "You are offline. Check Wi-Fi or mobile data.",
        NavigationFailure::HostNotFound => "This site's address was not found.",
        NavigationFailure::Unreachable => "This site did not accept the connection.",
        NavigationFailure::TimedOut => "This site took too long to answer.",
        NavigationFailure::Insecure | NavigationFailure::Certificate(_) => {
            "A secure connection to this site could not be made."
        }
        NavigationFailure::Blocked => "Content blocking stopped this page.",
        _ => "This page could not be opened.",
    }
}

/// The page's load failed: the chrome shows why, with a retry, in place of
/// the page view.
fn load_failed(app: &AppHandle, id: &str, failure: NavigationFailure) {
    let changed = app
        .state::<Shared>()
        .model()
        .fail_load(id, failure_text(failure));
    if changed {
        emit_state(app);
        refresh(app);
    }
}

/// The rect the active page takes in `root`, once the chrome reported one.
fn slot(root: &objc2_ui_kit::UIView, layout: Option<Layout>) -> Option<CGRect> {
    let bounds = root.bounds();
    let rect = layout?.page_rect(bounds.size.width, bounds.size.height)?;
    Some(CGRect {
        origin: CGPoint::new(rect.x, rect.y),
        size: CGSize::new(rect.width, rect.height),
    })
}

/// Loads `url` in tab `id`'s `view`. The Pencil test page comes from the app
/// itself, under its own address, so it reloads and restores like any page.
/// An applet address loaded here is the app's own load, so its navigation
/// is admitted (`applet_door::expect_load`).
fn load(view: &wry::WebView, id: &str, url: &str) {
    super::applet_door::expect_load(id, url);
    if url != PENCIL_TEST_URL {
        if let Err(error) = view.load_url(url) {
            eprintln!("zephium-mobile: page not loaded: {error}");
        }
        return;
    }
    let Some(base) = NSURL::URLWithString(&NSString::from_str(PENCIL_TEST_URL)) else {
        return;
    };
    let html = NSString::from_str(PENCIL_TEST_HTML);
    let web = view.webview();
    // SAFETY: WKWebView `loadHTMLString:baseURL:` with a string and a URL,
    // on the main thread; the navigation it returns is not needed.
    unsafe {
        let _: Option<Retained<AnyObject>> =
            msg_send![&*web, loadHTMLString: &*html, baseURL: &*base];
    }
}

/// A tab not loading when its view is made was restored at launch.
fn create(app: &AppHandle, pages: &mut Pages, id: &str, url: &str, private: bool, restored: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        eprintln!("zephium-mobile: no main window for a page");
        return;
    };
    let load_id = id.to_owned();
    let policy_app = app.clone();
    let policy_id = id.to_owned();
    let failed_app = app.clone();
    let failed_id = id.to_owned();
    let door_app = app.clone();
    // What the app has learned of the pencil so far seeds the page's
    // `appletHost.pencil`.
    let support = support_script(pencil::capabilities());
    // No address yet: the view first takes its place and gets its delegates,
    // so the first load already shows in the right rect and can open dialogs.
    let built = WebViewBuilder::new()
        .with_incognito(private)
        .with_initialization_script_for_main_only(crate::applet::calls::door_script(), true)
        .with_initialization_script_for_main_only(&support, true)
        .with_asynchronous_custom_protocol(
            crate::applet::APPLET_SCHEME.into(),
            super::applet_host::scheme_handler(app.clone(), id.to_owned()),
        )
        .with_back_forward_navigation_gestures(true)
        .with_apple_navigation_action_handler(move |url, action| {
            if url == PENCIL_TEST_URL && action.target_is_main_frame == Some(true) {
                return test_page_policy(&policy_app, &policy_id, &action);
            }
            navigation_policy(&policy_app, &policy_id, private, url, action)
        })
        .with_navigation_failure_handler(move |_, failure, _| {
            load_failed(&failed_app, &failed_id, failure);
        })
        .with_on_page_load_handler(move |event, url| {
            // wry reports `Started` at WebKit's commit of a new main-frame
            // document: what the old page asked of the pencil ends.
            if matches!(event, PageLoadEvent::Started) {
                pencil_page::document_changed(&load_id);
                super::applet_door::document_changed(&door_app, &load_id, &url);
            }
            if matches!(event, PageLoadEvent::Finished) {
                let observer = PAGES
                    .try_with(|pages| {
                        pages
                            .try_borrow()
                            .ok()
                            .and_then(|pages| pages.views.get(&load_id).map(|p| p.observer.clone()))
                    })
                    .ok()
                    .flatten();
                if let Some(observer) = observer {
                    observer.loaded(&url);
                }
            }
        })
        .build_as_child(&window);
    let view = match built {
        Ok(view) => view,
        Err(error) => {
            eprintln!("zephium-mobile: page view not made: {error}");
            return;
        }
    };
    let web = view.webview();
    // The page keeps its margins to the window's edges when the window
    // turns; the chrome then reports the new insets.
    web.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
    web.setHidden(true);
    if pages.blocking {
        if let Some(rules) = &pages.rules {
            // SAFETY: a compiled rule list added to this view's controller,
            // on the main thread.
            unsafe { view.manager().addContentRuleList(rules) };
        }
    }
    let ui = PageUiDelegate::install(mtm, app.clone(), id.to_owned(), private, &web);
    ui::enable_find(&web);
    if let Some(frame) = web.superview().and_then(|root| slot(&root, pages.layout)) {
        web.setFrame(frame);
    }
    ui::enable_swipes(&web);
    pencil::attach(mtm, app, &web);
    pencil_page::attach(mtm, id, &view);
    super::applet_door::attach(mtm, app, id, &view);
    let observer = PageObserver::new(mtm, app.clone(), id.to_owned(), private, restored, web);
    load(&view, id, url);
    pages.views.insert(
        id.to_owned(),
        Page {
            observer,
            _ui: ui,
            view,
        },
    );
}

fn place(app: &AppHandle, pages: &mut Pages) {
    let active = {
        let shared = app.state::<Shared>();
        let model = shared.model();
        model
            .active_id()
            .and_then(|id| model.tab(id))
            .filter(|tab| tab.error.is_none())
            .map(|tab| (tab.id.clone(), tab.url.clone(), tab.private, !tab.loading))
    };
    let shown = active.filter(|(_, url, _, _)| !blank(url));
    if let Some((id, url, private, restored)) = &shown {
        if !pages.views.contains_key(id) {
            create(app, pages, id, url, *private, *restored);
        }
    }
    let shown_id = shown.map(|(id, _, _, _)| id);
    for (id, page) in &pages.views {
        let web = page.view.webview();
        let rect = web.superview().and_then(|root| slot(&root, pages.layout));
        match rect {
            Some(rect) if shown_id.as_deref() == Some(id.as_str()) => {
                web.setFrame(rect);
                web.setHidden(false);
            }
            _ => web.setHidden(true),
        }
    }
}

/// Removes the page view of tab `id` and shows the active tab.
pub(crate) fn close(app: &AppHandle, id: String) {
    on_main(app, move |app| {
        PAGES.with_borrow_mut(|pages| {
            pencil_page::detach(&id);
            super::applet_door::detach(app, &id);
            pages.views.remove(&id);
            place(app, pages);
        });
    });
}

/// Shows the active tab's page, making it when needed, and hides the rest.
pub(crate) fn refresh(app: &AppHandle) {
    on_main(app, |app| PAGES.with_borrow_mut(|pages| place(app, pages)));
}

pub(crate) fn set_layout(app: &AppHandle, layout: Layout) {
    on_main(app, move |app| {
        PAGES.with_borrow_mut(|pages| {
            pages.layout = Some(layout.sanitized());
            place(app, pages);
        });
    });
}

/// Loads `url` in tab `id`'s view, or makes the view when it has none.
pub(crate) fn navigate(app: &AppHandle, id: String, url: String) {
    on_main(app, move |app| {
        PAGES.with_borrow_mut(|pages| {
            if let Some(page) = pages.views.get(&id) {
                load(&page.view, &id, &url);
            }
            place(app, pages);
        });
    });
}

pub(crate) fn act(app: &AppHandle, id: String, action: PageAction) {
    on_main(app, move |_| {
        // Clone the view out first: these calls report through key-value
        // observing at once, and that handler must find the map free.
        let web = PAGES.with_borrow(|pages| pages.views.get(&id).map(|p| p.view.webview()));
        let Some(web) = web else {
            return;
        };
        // SAFETY: WKWebView navigation methods, on the main thread; the
        // navigations they return are not needed.
        unsafe {
            match action {
                PageAction::Back => drop(web.goBack()),
                PageAction::Forward => drop(web.goForward()),
                PageAction::Reload => drop(web.reload()),
                PageAction::Stop => web.stopLoading(),
            }
        }
    });
}

/// Opens the share sheet for tab `id`'s page.
pub(crate) fn share(app: &AppHandle, id: String, url: String) {
    on_main(app, move |_| {
        let web = PAGES.with_borrow(|pages| pages.views.get(&id).map(|p| p.view.webview()));
        if let Some(web) = web {
            ui::share(&web, &url);
        }
    });
}

/// Shows the find bar over tab `id`'s page.
pub(crate) fn find(app: &AppHandle, id: String) {
    on_main(app, move |_| {
        let web = PAGES.with_borrow(|pages| pages.views.get(&id).map(|p| p.view.webview()));
        if let Some(web) = web {
            ui::find(&web);
        }
    });
}

/// Turns tab `id`'s back and forward swipes on or off; a development check.
#[cfg(debug_assertions)]
pub(crate) fn set_swipes(app: &AppHandle, id: String, on: bool) {
    on_main(app, move |_| {
        let web = PAGES.with_borrow(|pages| pages.views.get(&id).map(|p| p.view.webview()));
        if let Some(web) = web {
            // SAFETY: a WKWebView property setter, on the main thread.
            unsafe {
                let () = objc2::msg_send![&*web, setAllowsBackForwardNavigationGestures: on];
            }
        }
    });
}

/// Gesture recognizers of tab `id`'s page view; a development check.
#[cfg(debug_assertions)]
pub(crate) fn gestures(
    app: &AppHandle,
    id: String,
    done: impl FnOnce(Vec<String>) + Send + 'static,
) {
    on_main(app, move |_| {
        let web = PAGES.with_borrow(|pages| pages.views.get(&id).map(|p| p.view.webview()));
        done(web.map(|web| ui::gestures(&web)).unwrap_or_default());
    });
}

/// Runs the script `make` builds in the active tab's page, when that page is
/// shown; otherwise drops it. On the main thread.
pub(crate) fn run_in_active(app: &AppHandle, make: impl FnOnce(&WryWebView) -> String) {
    let id = {
        let shared = app.state::<Shared>();
        let model = shared.model();
        model.active_id().map(str::to_owned)
    };
    let Some(id) = id else {
        return;
    };
    let _ = PAGES.try_with(|pages| {
        let Ok(pages) = pages.try_borrow() else {
            return;
        };
        let Some(page) = pages.views.get(&id) else {
            return;
        };
        let web = page.view.webview();
        if web.isHidden() {
            return;
        }
        if let Err(error) = page.view.evaluate_script(&make(&web)) {
            eprintln!("zephium-mobile: page event not sent: {error}");
        }
    });
}

/// Turns content blocking on or off for every page.
pub(crate) fn set_blocking(app: &AppHandle, enabled: bool) {
    on_main(app, move |_| {
        PAGES.with_borrow_mut(|pages| {
            pages.blocking = enabled;
            apply_rules(pages);
        });
    });
}

/// The compiled blocker rules are ready; called on the main thread.
pub(crate) fn rules_ready(rules: Retained<WKContentRuleList>) {
    PAGES.with_borrow_mut(|pages| {
        pages.rules = Some(rules);
        apply_rules(pages);
    });
}

fn apply_rules(pages: &Pages) {
    let Some(rules) = &pages.rules else {
        return;
    };
    for page in pages.views.values() {
        let controller = page.view.manager();
        // SAFETY: adding or removing a compiled rule list on a view's own
        // controller, on the main thread. Removing one never added is a no-op.
        unsafe {
            controller.removeContentRuleList(rules);
            if pages.blocking {
                controller.addContentRuleList(rules);
            }
        }
    }
}

/// Runs `script` in tab `id`'s page and passes on its JSON result; a
/// development check.
#[cfg(debug_assertions)]
pub(crate) fn evaluate(
    app: &AppHandle,
    id: String,
    script: String,
    done: impl Fn(String) + Send + 'static,
) {
    on_main(app, move |_| {
        PAGES.with_borrow(|pages| match pages.views.get(&id) {
            Some(page) => {
                if let Err(error) = page.view.evaluate_script_with_callback(&script, done) {
                    eprintln!("zephium-mobile: script not run: {error}");
                }
            }
            None => done("null".into()),
        });
    });
}
