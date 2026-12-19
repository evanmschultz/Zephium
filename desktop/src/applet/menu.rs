//! "Back to Browser" in the menu bar's View menu, with its shortcut, while an
//! applet holds the window. Page keys never reach the chrome, and the applet
//! view has the keyboard. WebKit offers a key equivalent to the page before
//! the menu bar, so a page could keep the menu's shortcut to itself: while an
//! applet shows, a local key monitor takes Command-Option-B in the main
//! window before any view sees it, and the menu item stays for the pointer,
//! VoiceOver and Control-F2.
//!
//! The item is added when an applet shows and taken out when it leaves. The
//! menu bar is built elsewhere and may be built again while an applet shows
//! (a keymap change); the item then comes back with the next open.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use tauri::menu::{MenuItemBuilder, MenuItemKind, Submenu};
use tauri::{AppHandle, Manager, Wry};

/// The item's id; a menu event with it leaves the applet.
pub(super) const BACK: &str = "applet.back";
/// Command-Option-B: B for back, as on the iPad. Command-Shift-B shows the
/// bookmarks.
pub(super) const BACK_KEYS: &str = "CmdOrCtrl+Alt+B";
const BACK_LABEL: &str = "Back to Browser";
/// An item only View holds, which finds it in any language.
const VIEW_MARK: &str = "nav.reload";

fn view_menu(app: &AppHandle) -> Option<Submenu<Wry>> {
    app.menu()?
        .items()
        .ok()?
        .into_iter()
        .find_map(|item| match item {
            MenuItemKind::Submenu(menu) if menu.get(VIEW_MARK).is_some() => Some(menu),
            _ => None,
        })
}

thread_local! {
    /// The key monitor, while an applet shows. Main thread only.
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

/// Whether a key press is Back's: Command and Option, no other modifier,
/// and the key that types "b" unmodified (so the layout decides).
fn is_back_key(
    command: bool,
    option: bool,
    shift: bool,
    control: bool,
    typed: Option<&str>,
) -> bool {
    command && option && !shift && !control && typed.is_some_and(|t| t.eq_ignore_ascii_case("b"))
}

/// Takes Back's keys in the main window while an applet shows, before the
/// applet's page can see them. On the main thread.
fn watch_keys(app: &AppHandle, on: bool) {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};
    use std::ptr::NonNull;

    if !on {
        if let Some(monitor) = MONITOR.with_borrow_mut(Option::take) {
            // SAFETY: the monitor was added by this module and is removed once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        return;
    }
    if MONITOR.with_borrow(Option::is_some) {
        return;
    }
    let Some(main) = app.get_webview_window(crate::MAIN_LABEL) else {
        return;
    };
    let Ok(main_window) = main.ns_window() else {
        return;
    };
    let main_window = main_window as usize;
    let leave_app = app.clone();
    let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit lends a live event for the duration of the block.
        let event_ref = unsafe { event.as_ref() };
        let Some(mtm) = MainThreadMarker::new() else {
            return event.as_ptr();
        };
        let in_main = event_ref
            .window(mtm)
            .is_some_and(|w| Retained::as_ptr(&w) as usize == main_window);
        if !in_main {
            return event.as_ptr();
        }
        let flags = event_ref.modifierFlags();
        let typed = event_ref
            .charactersByApplyingModifiers(NSEventModifierFlags::empty())
            .map(|text| text.to_string());
        let back = is_back_key(
            flags.contains(NSEventModifierFlags::Command),
            flags.contains(NSEventModifierFlags::Option),
            flags.contains(NSEventModifierFlags::Shift),
            flags.contains(NSEventModifierFlags::Control),
            typed.as_deref(),
        );
        if !back {
            return event.as_ptr();
        }
        if !event_ref.isARepeat() {
            let app = leave_app.clone();
            tauri::async_runtime::spawn(async move {
                super::view::leave(&app).await;
            });
        }
        std::ptr::null_mut()
    });
    // SAFETY: the block returns the event it was given, or null to consume
    // it, as AppKit requires; an app-local monitor, not a global input hook.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
    };
    MONITOR.with_borrow_mut(|slot| *slot = monitor);
}

/// Puts the item in View while an applet shows, and takes it out after, and
/// with it the key monitor. On the main thread.
pub(super) fn offer_back(app: &AppHandle, shown: bool) {
    watch_keys(app, shown);
    let Some(view) = view_menu(app) else {
        return;
    };
    match (shown, view.get(BACK)) {
        (true, None) => {
            let item = MenuItemBuilder::with_id(BACK, crate::menu_text::label(BACK_LABEL))
                .accelerator(BACK_KEYS)
                .build(app);
            match item {
                Ok(item) => {
                    if let Err(error) = view.append(&item) {
                        eprintln!("applets: Back to Browser was not added to View: {error}");
                    }
                }
                Err(error) => eprintln!("applets: Back to Browser was not made: {error}"),
            }
        }
        (false, Some(item)) => {
            let _ = view.remove(&item);
        }
        _ => {}
    }
}

/// Listens for the item. The app's own menu handler hears the id too and
/// finds no command of its own for it.
pub(super) fn listen(app: &AppHandle) {
    app.on_menu_event(|app, event| {
        if event.id().0.as_str() == BACK {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                super::view::leave(&app).await;
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_is_command_option_b_and_nothing_else() {
        assert!(is_back_key(true, true, false, false, Some("b")));
        assert!(is_back_key(true, true, false, false, Some("B")));
        // Command-Shift-B is the bookmarks; Command-B is the page's.
        assert!(!is_back_key(true, false, true, false, Some("b")));
        assert!(!is_back_key(true, false, false, false, Some("b")));
        assert!(!is_back_key(true, true, true, false, Some("b")));
        assert!(!is_back_key(true, true, false, true, Some("b")));
        assert!(!is_back_key(false, true, false, false, Some("b")));
        assert!(!is_back_key(true, true, false, false, Some("n")));
        assert!(!is_back_key(true, true, false, false, None));
    }
}
