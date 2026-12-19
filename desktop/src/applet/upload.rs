//! File inputs in an applet's page on the Mac. WebKit asks for a file when
//! the person activates an `<input type=file>`; this module answers with
//! the native open panel as a sheet on the main window, and hands the page
//! only the files the person picked there. The page never names a path and
//! never sees one beyond what WebKit gives any page for a picked file.
//!
//! A panel opens only for the applet's own `applet://<name>` origin, while
//! its view shows in the key window and no other sheet is up, one at a
//! time. The pick goes back only if the same document of the same view
//! still shows when the person confirms; leaving the applet, removing it,
//! or a new document cancels the panel. Main thread only.

use std::cell::RefCell;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel, NSWindow};
use objc2_foundation::NSString;
use objc2_web_kit::WKWebView;
use wry::{FileUploadRequest, FileUploadResponder};

use super::{door, rules};

/// The panel on screen, at most one.
struct Pending {
    name: String,
    generation: u64,
    multiple: bool,
    panel: Retained<NSOpenPanel>,
    view: Retained<WKWebView>,
    window: Retained<NSWindow>,
    responder: FileUploadResponder,
    /// Tells this panel from a later one.
    serial: u64,
}

thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static SERIAL: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Whether `pending`'s pick may still go back to its page.
fn still_current(pending: &Pending, shows: bool) -> bool {
    shows
        && door::generation(&pending.name) == Some(pending.generation)
        && pending.window.isVisible()
        && !pending.view.isHiddenOrHasHiddenAncestor()
        && pending
            .view
            .window()
            .is_some_and(|window| std::ptr::eq(&*window, &*pending.window))
}

/// Applet `name`'s page asks for files. `shows`: its view is the one that
/// shows. Anything that does not hold cancels the request at once.
pub(super) fn present(
    name: &str,
    shows: bool,
    view: &WKWebView,
    request: FileUploadRequest,
    responder: FileUploadResponder,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if !shows
        || !rules::picker_belongs(request.origin.scheme(), request.origin.host(), name)
        || view.isHiddenOrHasHiddenAncestor()
    {
        return;
    }
    let Some(window) = view.window() else {
        return;
    };
    if !window.isKeyWindow() || !window.isVisible() || window.attachedSheet().is_some() {
        return;
    }
    let Some(generation) = door::generation(name) else {
        return;
    };
    if PENDING.with_borrow(Option::is_some) {
        // One panel at a time: a second request is refused, not queued.
        return;
    }
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(request.allows_directories);
    panel.setCanChooseFiles(!request.allows_directories);
    panel.setAllowsMultipleSelection(request.allows_multiple_selection);
    panel.setCanCreateDirectories(false);
    panel.setMessage(Some(&NSString::from_str(&format!(
        "Choose {} to give {name}",
        if request.allows_directories {
            "folders"
        } else {
            "files"
        }
    ))));
    // AppKit calls can come back in: check again before the sheet.
    if view.isHiddenOrHasHiddenAncestor()
        || !window.isKeyWindow()
        || window.attachedSheet().is_some()
        || door::generation(name) != Some(generation)
    {
        return;
    }
    let serial = SERIAL.get().wrapping_add(1);
    SERIAL.set(serial);
    let pending = Pending {
        name: name.to_owned(),
        generation,
        multiple: request.allows_multiple_selection,
        panel: panel.clone(),
        view: view.into(),
        window: window.clone(),
        responder,
        serial,
    };
    PENDING.with_borrow_mut(|slot| *slot = Some(pending));
    let completion = RcBlock::new(move |response: NSModalResponse| finish(serial, response));
    panel.beginSheetModalForWindow_completionHandler(&window, &completion);
}

/// The person closed panel `serial`.
fn finish(serial: u64, response: NSModalResponse) {
    let Some(pending) =
        PENDING.with_borrow_mut(|slot| slot.take_if(|pending| pending.serial == serial))
    else {
        return;
    };
    let shows = still_current(&pending, true);
    let urls = (response == NSModalResponseOK && shows).then(|| pending.panel.URLs());
    let urls = urls.as_deref().filter(|urls| {
        rules::pick_fits(urls.len(), pending.multiple) && urls.iter().all(|url| url.isFileURL())
    });
    // The panel may still be on screen when its completion runs.
    pending.panel.orderOut(None);
    let urls = urls.filter(|_| still_current(&pending, true));
    pending.responder.respond(urls);
}

fn cancel_pending(pending: Pending) {
    // The slot is empty before AppKit can call the old completion.
    // SAFETY: NSSavePanel `cancel:` on the main thread, for a panel this
    // module opened.
    unsafe { pending.panel.cancel(None) };
    pending.panel.orderOut(None);
    pending.responder.respond(None);
}

/// Cancels the panel applet `name`'s page opened, if any: its document is
/// gone.
pub(super) fn cancel(name: &str) {
    let pending = PENDING.with_borrow_mut(|slot| slot.take_if(|pending| pending.name == name));
    if let Some(pending) = pending {
        cancel_pending(pending);
    }
}

/// Cancels any panel: the applet left the window or went away.
pub(super) fn cancel_all() {
    if let Some(pending) = PENDING.with_borrow_mut(Option::take) {
        cancel_pending(pending);
    }
}
