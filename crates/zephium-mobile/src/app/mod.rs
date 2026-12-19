//! The Tauri app. iOS only.

mod applet_door;
mod applet_host;
mod applet_keys;
mod approval;
mod blocking;
mod commands;
#[cfg(debug_assertions)]
mod debug;
mod keys;
mod library;
mod observer;
mod ops;
mod page_host;
mod pages;
mod pair_link;
mod pencil;
mod pencil_page;
mod scanner;
mod scene;
mod split_host;
mod sync;
mod ui;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

use crate::backend::{self, AppFiles, Backend, Prefs};
use crate::contract::{NOTICE_EVENT, STATE_EVENT};
use crate::library_model::TabRef;
use crate::library_sync::LibraryService;
use crate::model::{Model, SavedTabs, NEW_TAB_URL};
use crate::schedule::Trigger;

/// Label of the one window; its webview is the chrome.
pub(crate) const MAIN_WINDOW: &str = "main";

/// How long the store may take to write buffered visits when the app leaves
/// the front.
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct Shared {
    model: Mutex<Model>,
    files: OnceLock<AppFiles>,
    backend: OnceLock<Arc<Backend>>,
    /// The tabs last written to disk, so an unchanged list is not written.
    saved: Mutex<Option<SavedTabs>>,
    pub(crate) sync: sync::SyncControl,
    /// The shared spaces, once `library.json` is read.
    library: OnceLock<LibraryService>,
    library_view: library::LibraryView,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding a lock leaves plain data; keep serving it.
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Shared {
    pub(crate) fn model(&self) -> MutexGuard<'_, Model> {
        lock(&self.model)
    }

    pub(crate) fn files(&self) -> Option<&AppFiles> {
        self.files.get()
    }

    /// History, once it has opened.
    pub(crate) fn backend(&self) -> Option<Arc<Backend>> {
        self.backend.get().cloned()
    }

    /// The shared spaces, once they are read at launch.
    pub(crate) fn library(&self) -> Option<&LibraryService> {
        self.library.get()
    }

    pub(crate) fn prefs(&self) -> Prefs {
        let model = self.model();
        Prefs {
            settings: model.settings,
            sync_enabled: model.sync.enabled,
            button: model.button,
        }
    }

    fn save_tabs(&self, tabs: SavedTabs) {
        let mut saved = lock(&self.saved);
        if saved.as_ref() == Some(&tabs) {
            return;
        }
        let Some(files) = self.files() else {
            return;
        };
        match files.save_tabs(&tabs) {
            Ok(()) => *saved = Some(tabs),
            Err(error) => eprintln!("zephium-mobile: tabs not saved: {error}"),
        }
    }
}

/// Sends the whole state to the chrome and keeps the tab list on disk.
pub(crate) fn emit_state(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let (state, tabs) = {
        let model = shared.model();
        (model.snapshot(), model.saved_tabs())
    };
    shared.save_tabs(tabs);
    library::after_tabs(app, &state);
    if let Err(error) = app.emit(STATE_EVENT, state) {
        eprintln!("zephium-mobile: state event not sent: {error}");
    }
}

/// Shows `message` in the chrome as a short notice.
pub(crate) fn emit_notice(app: &AppHandle, message: &str) {
    if let Err(error) = app.emit(NOTICE_EVENT, message) {
        eprintln!("zephium-mobile: notice not sent: {error}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let built = tauri::Builder::default()
        .manage(Shared::default())
        .manage(applet_host::AppletState::default())
        .invoke_handler(tauri::generate_handler![
            commands::mobile_bootstrap,
            commands::tab_open,
            commands::tab_close,
            commands::tab_activate,
            commands::tab_open_beside,
            commands::split_close,
            commands::tab_navigate,
            commands::tab_back,
            commands::tab_forward,
            commands::tab_reload,
            commands::tab_stop,
            commands::tab_share,
            commands::tab_find,
            commands::chrome_set_layout,
            commands::chrome_navigation,
            commands::history_search,
            commands::history_page,
            commands::history_forget,
            commands::history_clear,
            commands::sync_pair,
            commands::sync_pairing_cancel,
            commands::sync_scan,
            commands::sync_unpair,
            commands::sync_now,
            commands::sync_set_enabled,
            commands::settings_set,
            commands::pencil_test_open,
            commands::keyboard_test_open,
            library::library,
            applet_host::applets_list,
            applet_host::applet_pair,
            applet_host::applet_sync_now,
            applet_host::applet_open,
            applet_host::applet_open_beside,
            applet_host::applet_remove,
            applet_host::applet_connections_list,
            applet_host::applet_connection_save,
            applet_host::applet_connection_remove,
        ])
        .setup(|app| setup(app.handle()).map_err(|error| error.into()))
        .build(tauri::generate_context!());
    match built {
        Ok(app) => app.run(on_event),
        Err(error) => eprintln!("zephium-mobile: the app did not start: {error}"),
    }
}

/// What this device is ("iPhone", "iPad"), read once on the main thread.
static DEVICE_MODEL: OnceLock<Option<String>> = OnceLock::new();

pub(crate) fn device_model() -> Option<String> {
    DEVICE_MODEL.get().cloned().flatten()
}

fn read_device_model() -> Option<String> {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;
    let class = AnyClass::get(c"UIDevice")?;
    // SAFETY: UIDevice `currentDevice` and `model` (a non-null NSString),
    // on the main thread during setup.
    let model: Retained<NSString> = unsafe {
        let device: Retained<AnyObject> = msg_send![class, currentDevice];
        msg_send![&*device, model]
    };
    let model = model.to_string();
    let fits = !model.is_empty()
        && model.chars().count() <= zephium_sync::wire::MAX_MODEL_CHARS
        && !model.chars().any(char::is_control);
    fits.then_some(model)
}

fn setup(app: &AppHandle) -> Result<(), String> {
    let _ = DEVICE_MODEL.set(read_device_model());
    let dir: PathBuf = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("no data folder: {error}"))?;
    crate::files::create_private_dir(&dir).map_err(|error| format!("data folder: {error}"))?;
    let files = AppFiles::new(&dir);
    let prefs = files.load_prefs();
    let saved = files.load_tabs();
    let link = files.link();
    let shared = app.state::<Shared>();
    {
        let mut model = shared.model();
        model.settings = prefs.settings;
        model.button = prefs.button;
        model.device = device_model();
        model.sync = backend::sync_status(link.as_ref(), prefs.sync_enabled, None, None);
        model.restore(saved.clone());
        if model.active_id().is_none() {
            model.open(NEW_TAB_URL, false).map_err(|e| e.to_string())?;
        }
    }
    *lock(&shared.saved) = Some(saved);
    // The spaces, and the space each restored tab was in; tabs from before
    // spaces go to the first space.
    let library = LibraryService::open(&dir);
    {
        let model = shared.model();
        let tabs = model.snapshot().tabs;
        let refs: Vec<TabRef<'_>> = tabs
            .iter()
            .map(|tab| TabRef {
                id: &tab.id,
                url: &tab.url,
                title: &tab.title,
                private: tab.private,
            })
            .collect();
        library.restore_tabs(&refs, model.active_id());
    }
    library.follow_active();
    let _ = shared.library.set(library);
    let pending = files.pending();
    let _ = shared.files.set(files);
    shared.sync.foreground(true);
    sync::start(app);
    // A pairing that waited for the Mac when the app last stopped goes on.
    if let Some(pending) = pending {
        approval::start(app, &pending);
    }
    applet_host::start(app, &dir);

    let opening = app.clone();
    std::thread::Builder::new()
        .name("zephium-history-open".into())
        .spawn(move || open_history(&opening, &dir))
        .map_err(|error| format!("history thread: {error}"))?;

    pages::set_blocking(app, prefs.settings.content_blocking);
    // The shortcuts go in the menu bar, and the window host takes the
    // chrome, before any page exists; the keyboard focus starts inside it.
    pages::on_main(app, |app| {
        keys::install_main_menu(true);
        let _ = page_host::prepare(app);
        keys::ensure_focus(app);
    });
    blocking::start(app);
    #[cfg(debug_assertions)]
    debug::start(app);
    Ok(())
}

fn open_history(app: &AppHandle, dir: &std::path::Path) {
    match Backend::open(dir) {
        Ok(opened) => {
            let shared = app.state::<Shared>();
            let opened = Arc::new(opened);
            if let Some(link) = shared.files().and_then(AppFiles::link) {
                shared.model().sync.last_sync_at = opened.last_sync_at(&link);
            }
            let _ = shared.backend.set(opened);
            emit_state(app);
            shared.sync.trigger(Trigger::Launch);
        }
        Err(error) => eprintln!("zephium-mobile: history is not available: {error}"),
    }
}

fn on_event(app: &AppHandle, event: RunEvent) {
    let event = match event {
        RunEvent::WindowEvent { event, .. } => event,
        RunEvent::SceneRequested { scene, .. } => {
            scene::adopt(app, &*scene);
            return;
        }
        RunEvent::Opened { urls } => {
            pair_link::opened(app, &urls);
            applet_host::opened(app, &urls);
            return;
        }
        _ => return,
    };
    let shared = app.state::<Shared>();
    match event {
        WindowEvent::Focused(true) => {
            shared.sync.foreground(true);
            shared.sync.trigger(Trigger::Foreground);
            pages::on_main(app, pair_link::ask_waiting);
            pages::on_main(app, applet_host::on_front);
            pages::on_main(app, keys::ensure_focus);
        }
        WindowEvent::Focused(false) => {
            shared.sync.foreground(false);
            applet_host::leaving(app);
            // The app may be suspended next: write buffered visits and sync
            // them inside a background task, which iOS lets finish.
            let Some(backend) = shared.backend() else {
                return;
            };
            let task = scene::begin_background_task();
            let leaving = app.clone();
            let spawned = std::thread::Builder::new()
                .name("zephium-leaving".into())
                .spawn(move || {
                    backend.flush(Instant::now() + FLUSH_LIMIT);
                    sync::run_leaving(&leaving, &backend);
                    pages::on_main(&leaving, move |_| scene::end_background_task(task));
                });
            if spawned.is_err() {
                scene::end_background_task(task);
            }
        }
        _ => {}
    }
}
