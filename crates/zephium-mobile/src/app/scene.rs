//! The app's one window across iPad scenes, and background time when the
//! app leaves the front. UIKit is driven through messages here, as the
//! bindings in use do not cover these classes.

use std::sync::atomic::{AtomicUsize, Ordering};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker, Message};
use objc2_foundation::NSString;
use objc2_ui_kit::UIApplication;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tauri::{AppHandle, Manager};

use super::MAIN_WINDOW;

/// UISceneActivationStateUnattached: the scene is gone or not yet connected.
const SCENE_UNATTACHED: isize = -1;
/// UISceneActivationStateForegroundActive: the scene is in front and takes
/// input.
const SCENE_FRONT: isize = 0;
/// UIBackgroundTaskInvalid.
const NO_TASK: usize = 0;

/// The background task running now, if any.
static TASK: AtomicUsize = AtomicUsize::new(NO_TASK);

/// The UIWindow that holds the chrome and the page views.
fn main_window(app: &AppHandle) -> Option<Retained<AnyObject>> {
    let window = app.get_webview_window(MAIN_WINDOW)?;
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::UiKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: the handle's view is the live UIView of the main window, read
    // on the main thread; `window` returns the UIWindow that holds it.
    unsafe {
        let view: &AnyObject = handle.ui_view.cast::<AnyObject>().as_ref();
        msg_send![view, window]
    }
}

/// The main UIWindow while its scene is in front and takes input, so a
/// dialog presented on it shows.
pub(crate) fn front_window(app: &AppHandle) -> Option<Retained<AnyObject>> {
    let window = main_window(app)?;
    // SAFETY: UIWindow `windowScene` and UIScene `activationState`, on the
    // main thread.
    let state: isize = unsafe {
        let scene: Option<Retained<AnyObject>> = msg_send![&*window, windowScene];
        msg_send![&*scene?, activationState]
    };
    (state == SCENE_FRONT).then_some(window)
}

/// iPadOS connected another scene: a "New Window" request, or a scene made
/// again after the system discarded the app's background scene. This app has
/// one window. A window whose scene is gone moves to the new scene; while it
/// still has a live scene, the extra one is closed again.
pub(crate) fn adopt<S: Message>(app: &AppHandle, scene: &S) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(window) = main_window(app) else {
        return;
    };
    // SAFETY: UIWindow `windowScene`, UIScene `activationState` and
    // `session`, UIWindow `setWindowScene:` and `makeKeyAndVisible`, and
    // UIApplication `requestSceneSessionDestruction:options:errorHandler:`,
    // with their documented argument types, on the main thread.
    unsafe {
        let current: Option<Retained<AnyObject>> = msg_send![&*window, windowScene];
        let live = current.is_some_and(|current| {
            let state: isize = msg_send![&*current, activationState];
            state != SCENE_UNATTACHED
        });
        if live {
            let session: Retained<AnyObject> = msg_send![scene, session];
            let application = UIApplication::sharedApplication(mtm);
            let () = msg_send![
                &*application,
                requestSceneSessionDestruction: &*session,
                options: std::ptr::null::<AnyObject>(),
                errorHandler: std::ptr::null::<AnyObject>()
            ];
        } else {
            let () = msg_send![&*window, setWindowScene: scene];
            let () = msg_send![&*window, makeKeyAndVisible];
        }
    }
}

/// Asks iOS for time to finish work after the app leaves the front. Returns
/// the task to end, or `NO_TASK` when none was begun.
pub(crate) fn begin_background_task() -> usize {
    let Some(mtm) = MainThreadMarker::new() else {
        return NO_TASK;
    };
    if TASK.load(Ordering::Acquire) != NO_TASK {
        return NO_TASK;
    }
    let application = UIApplication::sharedApplication(mtm);
    let name = NSString::from_str("Zephium sync");
    // iOS calls this when the time is up; the task must end then.
    let expired = block2::RcBlock::new(|| end_background_task(TASK.load(Ordering::Acquire)));
    // SAFETY: UIApplication `beginBackgroundTaskWithName:expirationHandler:`
    // with its documented argument types, on the main thread.
    let task: usize = unsafe {
        msg_send![&*application, beginBackgroundTaskWithName: &*name, expirationHandler: &*expired]
    };
    TASK.store(task, Ordering::Release);
    task
}

/// Ends background task `task` once; a no-op for `NO_TASK` or a task already
/// ended.
pub(crate) fn end_background_task(task: usize) {
    if task == NO_TASK
        || TASK
            .compare_exchange(task, NO_TASK, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let application = UIApplication::sharedApplication(mtm);
    // SAFETY: UIApplication `endBackgroundTask:` with a task it returned, on
    // the main thread.
    unsafe {
        let () = msg_send![&*application, endBackgroundTask: task];
    }
}
