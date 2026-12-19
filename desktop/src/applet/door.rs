//! The applet door on the Mac. Each applet view gets one script message
//! handler, [`DOOR_HANDLER`], and the door script for its main frame only.
//! The handler takes a message only from the main frame of an
//! `applet://<name>/` document of that view's own applet; replies come back
//! here and are delivered only if the view still shows the same document.
//! Everything here lives on the main thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null;

use block2::Block;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSError, NSObjectProtocol, NSString};
use objc2_web_kit::{WKScriptMessageHandler, WKUserContentController};
use tauri::AppHandle;
use wry::{WebViewExtMacOS, WryWebView};
use zephium_applet::calls::{Bucket, DOOR_HANDLER, MAX_MESSAGE_BYTES};
use zephium_applet::{applet_name_of, TabApplets, APPLET_SCHEME};

use super::hub::{self, on_main, uptime};

pub(super) struct DoorIvars {
    name: String,
    app: AppHandle,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumDesktopAppletDoor"]
    #[ivars = DoorIvars]
    /// One applet view's door handler.
    pub(super) struct DoorHandler;

    unsafe impl NSObjectProtocol for DoorHandler {}

    // The protocol's required method sits in its own block: a debug build
    // checks it there when the class is registered, and aborts otherwise.
    unsafe impl WKScriptMessageHandler for DoorHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &AnyObject, message: &AnyObject) {
            received(&self.ivars().app, &self.ivars().name, message);
        }
    }
);

struct Door {
    _handler: Retained<DoorHandler>,
    controller: Retained<WKUserContentController>,
    web: Weak<WryWebView>,
    /// Counts the view's documents; a reply for an older one is dropped.
    generation: u64,
    /// The applet the current document is, and the applet load under way.
    applets: TabApplets,
    bucket: Bucket,
}

thread_local! {
    static DOORS: RefCell<HashMap<String, Door>> = RefCell::new(HashMap::new());
}

impl DoorHandler {
    fn new(mtm: MainThreadMarker, app: &AppHandle, name: &str) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DoorIvars {
            name: name.to_owned(),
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

fn received(app: &AppHandle, name: &str, message: &AnyObject) {
    let Some((from, text)) = read(message) else {
        return;
    };
    if !from.main || !from.scheme.eq_ignore_ascii_case(APPLET_SCHEME) || from.host != name {
        return;
    }
    let call = DOORS.with_borrow_mut(|doors| {
        let door = doors.get_mut(name)?;
        if door.applets.shown() != Some(name) {
            return None;
        }
        let limited = !door.bucket.allow(uptime());
        Some((door.generation, limited))
    });
    if let Some((generation, limited)) = call {
        hub::call(app, generation, name.to_owned(), text, limited);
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

/// The view of `name`, if it still shows document `generation` of it.
fn live_view(name: &str, generation: Option<u64>) -> Option<Retained<WryWebView>> {
    DOORS.with_borrow(|doors| {
        let door = doors.get(name)?;
        if generation.is_some_and(|g| g != door.generation) || door.applets.shown() != Some(name) {
            return None;
        }
        let web = door.web.load()?;
        let url = current_url(&web)?;
        (applet_name_of(&url).as_deref() == Some(name)).then_some(web)
    })
}

/// Delivers a reply script to the view of `name`, if it still shows
/// document `generation`. Any thread.
pub(super) fn reply(app: &AppHandle, name: String, generation: u64, script: String) {
    on_main(app, move |_| {
        if let Some(web) = live_view(&name, Some(generation)) {
            evaluate(&web, &script);
        }
    });
}

/// Runs `script` in the view of `name`, whatever document of it shows.
/// Any thread.
pub(super) fn broadcast(app: &AppHandle, name: String, script: String) {
    on_main(app, move |_| {
        if let Some(web) = live_view(&name, None) {
            evaluate(&web, &script);
        }
    });
}

/// Gives the view of `name` its door handler. Once, when the view is made,
/// before it loads anything.
pub(super) fn attach(mtm: MainThreadMarker, app: &AppHandle, name: &str, view: &wry::WebView) {
    let handler = DoorHandler::new(mtm, app, name);
    let controller = view.manager();
    let handler_name = NSString::from_str(DOOR_HANDLER);
    // SAFETY: WKUserContentController `addScriptMessageHandler:name:` on
    // this view's own controller with a name nothing else uses; the
    // controller keeps the handler until `detach` or the view goes.
    unsafe {
        controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*handler), &handler_name);
    }
    let web = view.webview();
    DOORS.with_borrow_mut(|doors| {
        doors.insert(
            name.to_owned(),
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

/// The app is about to load `url` in the view of `name`: an applet address
/// it loads is admitted by that, never by the frame the load seems to come
/// from.
pub(super) fn expect_load(name: &str, url: &str) {
    DOORS.with_borrow_mut(|doors| {
        if let Some(door) = doors.get_mut(name) {
            door.applets.expect(url);
        }
    });
}

/// Whether the app loads `url` in the view of `name` now.
pub(super) fn is_expected(name: &str, url: &str) -> bool {
    DOORS.with_borrow(|doors| doors.get(name).is_some_and(|d| d.applets.is_expected(url)))
}

/// A main-frame navigation of the view of `name` to `url` was admitted.
pub(super) fn admitted(name: &str, url: &str) {
    DOORS.with_borrow_mut(|doors| {
        if let Some(door) = doors.get_mut(name) {
            door.applets.admitted(url);
        }
    });
}

/// Whether the view of `name` may get its applet's files now.
pub(super) fn serves(name: &str) -> bool {
    DOORS.with_borrow(|doors| doors.get(name).is_some_and(|d| d.applets.serves(name)))
}

/// The document generation of the view of `name`: it moves with each new
/// main-frame document and each lost page process.
pub(super) fn generation(name: &str) -> Option<u64> {
    DOORS.with_borrow(|doors| doors.get(name).map(|door| door.generation))
}

/// The view of `name` committed a new main-frame document at `url`.
pub(super) fn document_changed(app: &AppHandle, name: &str, url: &str) {
    let known = DOORS.with_borrow_mut(|doors| {
        let door = doors.get_mut(name)?;
        door.generation += 1;
        door.applets.committed(url);
        door.bucket = Bucket::default();
        Some((door.generation, door.applets.shown() == Some(name)))
    });
    if let Some((generation, shows)) = known {
        // The old document's streamed answers end with it.
        hub::streams_document(app, name, Some(generation));
        hub::view_shows(app, name, shows);
    }
}

/// The page process of the view of `name` went away: its document is gone,
/// and so are its calls under way.
pub(super) fn document_gone(app: &AppHandle, name: &str) {
    let known = DOORS.with_borrow_mut(|doors| {
        let door = doors.get_mut(name)?;
        door.generation += 1;
        door.applets.committed("about:blank");
        door.bucket = Bucket::default();
        Some(door.generation)
    });
    if let Some(generation) = known {
        hub::streams_document(app, name, Some(generation));
        hub::view_shows(app, name, false);
    }
}

/// The view of `name` goes: its handler goes first.
pub(super) fn detach(app: &AppHandle, name: &str) {
    let removed = DOORS.with_borrow_mut(|doors| doors.remove(name));
    if let Some(door) = removed {
        let handler_name = NSString::from_str(DOOR_HANDLER);
        // SAFETY: WKUserContentController `removeScriptMessageHandlerForName:`
        // for the name `attach` added, on the main thread.
        unsafe {
            door.controller
                .removeScriptMessageHandlerForName(&handler_name)
        };
    }
    hub::streams_document(app, name, None);
    hub::view_shows(app, name, false);
}
