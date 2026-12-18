//! The pairing dialog for a `zephium-sync://pair?...` link that iOS opens
//! the app with, as the Camera app does from the Mac's QR code. The words
//! and checks are in [`crate::pairing`]. Nothing is kept until the person
//! taps Pair; the link is never logged. Everything here runs on the main
//! thread.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use tauri::{AppHandle, Manager};
use url::Url;
use zephium_sync::client::PairingLink;

use super::pages::on_main;
use super::ui::{self, Button};
use super::{emit_notice, ops, scene, Shared};
use crate::backend::AppFiles;
use crate::pairing::{self, Opened};

thread_local! {
    /// The newest opened link, until its dialog shows.
    static WAITING: RefCell<Option<Opened>> = const { RefCell::new(None) };
    /// A pairing dialog is on screen.
    static ASKING: Cell<bool> = const { Cell::new(false) };
}

/// iOS opened the app with `urls`; addresses of other schemes are ignored.
pub(crate) fn opened(app: &AppHandle, urls: &[Url]) {
    let Some(opened) = pairing::read_opened(urls.iter().map(Url::as_str)) else {
        return;
    };
    WAITING.set(Some(opened));
    on_main(app, ask_waiting);
}

/// The in-app scanner read a pairing code: it goes the same way as a link
/// the Camera app opened. Main thread.
pub(crate) fn scanned(app: &AppHandle, opened: Opened) {
    WAITING.set(Some(opened));
    ask_waiting(app);
}

/// Shows the waiting link's dialog once the window is in front. A launch by
/// the link delivers it before the window is shown; the window coming to
/// the front calls this again. One dialog shows at a time; a link opened
/// meanwhile waits for it to close.
pub(crate) fn ask_waiting(app: &AppHandle) {
    if ASKING.get() {
        return;
    }
    let Some(presenter) = scene::front_window(app).and_then(|window| ui::window_presenter(&window))
    else {
        return;
    };
    let Some(opened) = WAITING.take() else {
        return;
    };
    let asking = Rc::new(Asking(app.clone()));
    // Set before the dialog is made: a dialog UIKit drops at once frees its
    // buttons, and their drop clears this again.
    ASKING.set(true);
    match opened {
        Opened::Pair(link) => {
            let paired = app
                .state::<Shared>()
                .files()
                .and_then(AppFiles::link)
                .is_some();
            let message = pairing::confirm_message(&link, paired);
            let cancel = Rc::clone(&asking);
            let pair_app = app.clone();
            let buttons = vec![
                Button::cancel(pairing::CANCEL_BUTTON, move || drop(cancel)),
                Button::new(pairing::PAIR_BUTTON, move || {
                    drop(asking);
                    pair(&pair_app, &link);
                }),
            ];
            ui::alert(&presenter, pairing::CONFIRM_TITLE, &message, buttons);
        }
        Opened::Refused(error) => {
            let buttons = vec![Button::cancel(pairing::OK_BUTTON, move || drop(asking))];
            let message = pairing::refused_message(error);
            ui::alert(&presenter, pairing::REFUSED_TITLE, &message, buttons);
        }
    }
}

/// Held by the dialog's buttons. The dialog has closed once the last is
/// dropped: by a tap, or with the dialog when the system takes it away. A
/// link that came meanwhile is asked about next.
struct Asking(AppHandle);

impl Drop for Asking {
    fn drop(&mut self) {
        ASKING.set(false);
        on_main(&self.0, ask_waiting);
    }
}

/// Starts pairing as the chrome's `sync_pair` command does: Settings shows
/// the code to check on the Mac, and the device is paired only once the Mac
/// approves it.
fn pair(app: &AppHandle, link: &PairingLink) {
    if let Err(error) = ops::pair(app, &link.to_link_string()) {
        emit_notice(app, &error);
    }
}
