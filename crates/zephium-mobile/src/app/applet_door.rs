//! The applet door on iOS. Each page view gets a second script message
//! handler, [`DOOR_HANDLER`], beside the Pencil one, and the door script
//! (`crate::applet::calls::door_script`) before the Pencil support script.
//! The handler takes a message only from the main frame of an
//! `applet://<name>/` document, and only for the applet that view's current
//! document is; every other page keeps exactly what it had. Calls run off the
//! main thread (`applet_host::call`); their replies come back here and are
//! delivered only if the view still shows the same document.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null;

use block2::Block;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, NSObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSError, NSObjectProtocol, NSString};
use objc2_web_kit::{WKScriptMessageHandler, WKUserContentController};
use tauri::AppHandle;
use wry::{WebViewExtIOS, WryWebView};

use super::applet_host;
use super::pages::on_main;
use super::pencil::uptime;
use crate::applet::calls::{door_script, Bucket, DOOR_HANDLER, MAX_MESSAGE_BYTES};
use crate::applet::{applet_name_of, TabApplets, APPLET_SCHEME};

/// `WKUserScriptInjectionTimeAtDocumentStart` (WKUserScript.h).
const INJECT_AT_DOCUMENT_START: isize = 0;

pub(crate) struct DoorIvars {
    tab: String,
    app: AppHandle,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumAppletDoor"]
    #[ivars = DoorIvars]
    /// One page view's applet door handler.
    pub(crate) struct DoorHandler;

    unsafe impl NSObjectProtocol for DoorHandler {}

    // The protocol's required method sits in its own block: a debug build
    // checks it there when the class is registered, and aborts otherwise.
    unsafe impl WKScriptMessageHandler for DoorHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &AnyObject, message: &AnyObject) {
            received(&self.ivars().app, &self.ivars().tab, message);
        }
    }
);

struct Door {
    _handler: Retained<DoorHandler>,
    controller: Retained<WKUserContentController>,
    web: Weak<WryWebView>,
    /// Counts the view's documents; a reply for an older one is dropped.
    generation: u64,
    /// The applet the current document is, and the applet loads under way.
    applets: TabApplets,
    bucket: Bucket,
}

thread_local! {
    static DOORS: RefCell<HashMap<String, Door>> = RefCell::new(HashMap::new());
}

impl DoorHandler {
    fn new(mtm: MainThreadMarker, app: &AppHandle, tab: &str) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DoorIvars {
            tab: tab.to_owned(),
            app: app.clone(),
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// A message's frame: main or not, and its security origin.
struct From {
    main: bool,
    scheme: String,
    host: String,
}

/// Reads a script message's frame and body. `None` when the body is not a
/// string or is too long.
fn read(message: &AnyObject) -> Option<(From, String)> {
    // SAFETY: WKScriptMessage `frameInfo` and `body`, WKFrameInfo
    // `isMainFrame` and `securityOrigin`, WKSecurityOrigin `protocol` and
    // `host`, NSString `length`, on the main thread; each getter read as
    // nullable, since a page can post `undefined`.
    unsafe {
        let frame: Option<Retained<AnyObject>> = msg_send![message, frameInfo];
        let frame = frame?;
        let main: bool = msg_send![&*frame, isMainFrame];
        let origin: Option<Retained<AnyObject>> = msg_send![&*frame, securityOrigin];
        let origin = origin?;
        let scheme: Option<Retained<NSString>> = msg_send![&*origin, protocol];
        let host: Option<Retained<NSString>> = msg_send![&*origin, host];
        let body: Option<Retained<AnyObject>> = msg_send![message, body];
        let text = body.and_then(|body| body.downcast::<NSString>().ok())?;
        if text.length() > MAX_MESSAGE_BYTES {
            return None;
        }
        let from = From {
            main,
            scheme: scheme.map(|s| s.to_string()).unwrap_or_default(),
            host: host.map(|s| s.to_string()).unwrap_or_default(),
        };
        Some((from, text.to_string()))
    }
}

fn received(app: &AppHandle, tab: &str, message: &AnyObject) {
    let Some((from, text)) = read(message) else {
        return;
    };
    if !from.main || !from.scheme.eq_ignore_ascii_case(APPLET_SCHEME) {
        return;
    }
    let call = DOORS.with_borrow_mut(|doors| {
        let door = doors.get_mut(tab)?;
        if door.applets.shown() != Some(from.host.as_str()) {
            return None;
        }
        let limited = !door.bucket.allow(uptime());
        Some((door.generation, limited))
    });
    if let Some((generation, limited)) = call {
        applet_host::call(app, tab.to_owned(), generation, from.host, text, limited);
    }
}

/// The address `web` shows now.
fn current_url(web: &WryWebView) -> Option<String> {
    // SAFETY: WKWebView `URL` and NSURL `absoluteString`, both nullable, on
    // the main thread.
    unsafe {
        let url: Option<Retained<AnyObject>> = msg_send![web, URL];
        let text: Option<Retained<NSString>> = msg_send![&*url?, absoluteString];
        text.map(|t| t.to_string())
    }
}

fn evaluate(web: &WryWebView, js: &str) {
    let js = NSString::from_str(js);
    // SAFETY: WKWebView `evaluateJavaScript:completionHandler:` with a
    // string and no handler (nullable), on the main thread.
    unsafe {
        let () = msg_send![
            web,
            evaluateJavaScript: &*js,
            completionHandler: null::<Block<dyn Fn(*mut AnyObject, *mut NSError)>>()
        ];
    }
}

/// The view of `tab`, if it still shows document `generation` of `name`.
fn live_view(tab: &str, generation: Option<u64>, name: &str) -> Option<Retained<WryWebView>> {
    DOORS.with_borrow(|doors| {
        let door = doors.get(tab)?;
        if generation.is_some_and(|g| g != door.generation) || door.applets.shown() != Some(name) {
            return None;
        }
        let web = door.web.load()?;
        let url = current_url(&web)?;
        (applet_name_of(&url).as_deref() == Some(name)).then_some(web)
    })
}

/// Delivers a reply script to tab `tab`, if it still shows document
/// `generation` of applet `name`. Any thread.
pub(crate) fn reply(app: &AppHandle, tab: String, generation: u64, name: String, script: String) {
    on_main(app, move |_| {
        if let Some(web) = live_view(&tab, Some(generation), &name) {
            evaluate(&web, &script);
        }
    });
}

/// Runs `script` in every tab that shows applet `name`. Any thread.
pub(crate) fn broadcast(app: &AppHandle, name: String, script: String) {
    on_main(app, move |_| {
        let tabs: Vec<String> = DOORS.with_borrow(|doors| {
            doors
                .iter()
                .filter(|(_, door)| door.applets.shown() == Some(name.as_str()))
                .map(|(tab, _)| tab.clone())
                .collect()
        });
        for tab in tabs {
            if let Some(web) = live_view(&tab, None, &name) {
                evaluate(&web, &script);
            }
        }
    });
}

/// Gives page view `view` of tab `tab` its door handler. Once, when the
/// view is made, before it loads anything.
pub(crate) fn attach(mtm: MainThreadMarker, app: &AppHandle, tab: &str, view: &wry::WebView) {
    let handler = DoorHandler::new(mtm, app, tab);
    let controller = view.manager();
    let name = NSString::from_str(DOOR_HANDLER);
    // SAFETY: WKUserContentController `addScriptMessageHandler:name:` on
    // this view's own controller with a name nothing else uses; the
    // controller keeps the handler until `detach` or the view goes.
    unsafe {
        controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*handler), &name);
    }
    let web = view.webview();
    DOORS.with_borrow_mut(|doors| {
        doors.insert(
            tab.to_owned(),
            Door {
                _handler: handler,
                controller,
                web: Weak::from(&*web),
                generation: 0,
                applets: TabApplets::default(),
                bucket: Bucket::default(),
            },
        );
    });
}

/// The app is about to load `url` in tab `tab`'s view: an applet address
/// it loads is admitted by that, never by the frame the load seems to come
/// from. On the main thread.
pub(crate) fn expect_load(tab: &str, url: &str) {
    DOORS.with_borrow_mut(|doors| {
        if let Some(door) = doors.get_mut(tab) {
            door.applets.expect(url);
        }
    });
}

/// Whether the app loads `url` in tab `tab`'s view now. On the main thread.
pub(crate) fn is_expected(tab: &str, url: &str) -> bool {
    DOORS.with_borrow(|doors| doors.get(tab).is_some_and(|d| d.applets.is_expected(url)))
}

/// A main-frame navigation of tab `tab` to applet address `url` was
/// admitted. On the main thread.
pub(crate) fn admitted(tab: &str, url: &str) {
    DOORS.with_borrow_mut(|doors| {
        if let Some(door) = doors.get_mut(tab) {
            door.applets.admitted(url);
        }
    });
}

/// Whether tab `tab`'s view may get applet `name`'s files. On the main
/// thread.
pub(crate) fn serves(tab: &str, name: &str) -> bool {
    DOORS.with_borrow(|doors| doors.get(tab).is_some_and(|d| d.applets.serves(name)))
}

/// Tab `tab`'s view committed a new main-frame document at `url`.
pub(crate) fn document_changed(app: &AppHandle, tab: &str, url: &str) {
    let applet = applet_name_of(url);
    let known = DOORS.with_borrow_mut(|doors| {
        let door = doors.get_mut(tab)?;
        door.generation += 1;
        door.applets.committed(url);
        door.bucket = Bucket::default();
        Some(door.generation)
    });
    if let Some(generation) = known {
        // The old document's streamed answers end with it.
        applet_host::streams_document(app, tab, Some(generation));
        applet_host::tab_shows(app, tab, applet);
    }
}

/// Tab `tab` closes: its handler goes.
pub(crate) fn detach(app: &AppHandle, tab: &str) {
    let removed = DOORS.with_borrow_mut(|doors| doors.remove(tab));
    if let Some(door) = removed {
        let name = NSString::from_str(DOOR_HANDLER);
        // SAFETY: WKUserContentController `removeScriptMessageHandlerForName:`
        // for the name `attach` added, on the main thread.
        unsafe { door.controller.removeScriptMessageHandlerForName(&name) };
    }
    applet_host::streams_document(app, tab, None);
    applet_host::tab_shows(app, tab, None);
}

/// Adds the door script to `controller`, for the next documents; the
/// Pencil support script must come after it. On the main thread.
pub(crate) fn add_door_script(controller: &AnyObject) {
    let Some(class) = AnyClass::get(c"WKUserScript") else {
        return;
    };
    let source = NSString::from_str(&door_script());
    // SAFETY: WKUserScript `initWithSource:injectionTime:forMainFrameOnly:`
    // (at document start, main frame only) and WKUserContentController
    // `addUserScript:`, on the main thread.
    unsafe {
        let script: Option<Retained<AnyObject>> = msg_send![
            msg_send![class, alloc],
            initWithSource: &*source,
            injectionTime: INJECT_AT_DOCUMENT_START,
            forMainFrameOnly: true
        ];
        if let Some(script) = script {
            let () = msg_send![controller, addUserScript: &*script];
        }
    }
}
