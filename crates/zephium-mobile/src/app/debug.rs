//! Development driver, in debug builds only: a test on the Mac drops
//! `debug-in.json` (a list of steps) into the app's data folder and reads
//! each step's result from `debug-out.jsonl`. Simulators have no touch
//! automation without a Simulator window; this drives the same operations
//! the chrome's commands run. Release builds have none of it.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use std::ptr::NonNull;

use block2::Block;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, MainThreadMarker};
use objc2_foundation::{NSError, NSString};
use objc2_ui_kit::UIApplication;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::pages::{self, on_main, PageAction};
use super::{
    keys, library, ops, page_host, pencil, pencil_page, scene, sync, ui, Shared, MAIN_WINDOW,
};
use crate::pencil_event::{Kind, Phase};
use crate::schedule::Scope;
use crate::shortcuts::Shortcut;

const IN_FILE: &str = "debug-in.json";
const OUT_FILE: &str = "debug-out.jsonl";

pub(crate) fn start(app: &AppHandle) {
    let Ok(dir) = app.path().app_data_dir() else {
        return;
    };
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("zephium-debug-driver".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(400));
            let input = dir.join(IN_FILE);
            let Ok(text) = std::fs::read_to_string(&input) else {
                continue;
            };
            let _ = std::fs::remove_file(&input);
            let steps: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
            for step in steps {
                let result = run_step(&app, &dir, &step);
                write_out(&dir, &json!({"step": redacted(step), "result": result}));
            }
        });
}

/// The step as written back: a pairing link carries the device secret.
fn redacted(mut step: Value) -> Value {
    if let Some(link) = step.get_mut("link") {
        *link = json!("<redacted>");
    }
    step
}

fn write_out(dir: &Path, value: &Value) {
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(OUT_FILE))
    {
        let _ = writeln!(file, "{value}");
    }
}

fn text<'a>(step: &'a Value, key: &str) -> Option<&'a str> {
    step.get(key).and_then(Value::as_str)
}

fn tab_id(app: &AppHandle, step: &Value) -> Option<String> {
    text(step, "id")
        .map(str::to_owned)
        .or_else(|| app.state::<Shared>().model().active_id().map(str::to_owned))
}

fn reply<T: serde::Serialize>(result: Result<T, String>) -> Value {
    match result {
        Ok(value) => json!({"ok": value}),
        Err(error) => json!({"error": error}),
    }
}

fn run_step(app: &AppHandle, dir: &Path, step: &Value) -> Value {
    let id = || tab_id(app, step).unwrap_or_default();
    match text(step, "op").unwrap_or_default() {
        "open" => reply(ops::open_tab(
            app,
            text(step, "url"),
            step.get("private")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        )),
        "navigate" => reply(ops::navigate(
            app,
            id(),
            text(step, "input").unwrap_or_default(),
        )),
        "activate" => reply(ops::activate(app, &id())),
        "close" => reply(ops::close_tab(app, id())),
        "back" => reply(ops::page_action(app, id(), PageAction::Back)),
        "reload" => reply(ops::page_action(app, id(), PageAction::Reload)),
        "state" => json!(app.state::<Shared>().model().snapshot()),
        "history" => json!(match text(step, "query") {
            Some(query) => ops::history_search(app, query, 50),
            None => ops::history_page(app, None, 50),
        }),
        "pair" => reply(ops::pair(app, text(step, "link").unwrap_or_default())),
        "pairing_cancel" => reply(ops::cancel_pairing(app)),
        // Opens the in-app scanner; on a simulator it says there is no camera.
        "scan" => {
            super::scanner::open(app);
            json!("queued")
        }
        // Has the app ask iOS to open `link`, as another app would.
        "open_url" => {
            let link = text(step, "link").unwrap_or_default().to_owned();
            on_main(app, move |_| pages::open_external(&link));
            json!("opened")
        }
        "alert_tap" => {
            let title = text(step, "title").unwrap_or_default().to_owned();
            let out = dir.to_owned();
            let label = step.clone();
            on_main(app, move |app| {
                write_out(
                    &out,
                    &json!({"step": label, "async": tap_alert(app, &title)}),
                );
            });
            json!("queued")
        }
        "sync" => reply(ops::sync_now(app)),
        // Spaces, as the chrome asks for them: `command` is a library
        // command in the chrome's shape.
        "library" => match step.get("command").cloned().map(serde_json::from_value) {
            Some(Ok(command)) => reply(library::run(app, command)),
            _ => json!({"error": "bad library command"}),
        },
        "library_state" => match app.state::<Shared>().library() {
            Some(service) => json!(service.state()),
            None => json!({"error": "spaces are not open"}),
        },
        // One exchange of spaces and open tabs, as a change starts it.
        "sync_state" => {
            let shared = app.state::<Shared>();
            match shared.files().and_then(|files| files.link()) {
                Some(link) => json!({"ok": sync::run(app, None, &link, Scope::State)}),
                None => json!({"error": "not paired"}),
            }
        }
        "settings" => match step.get("settings").cloned().map(serde_json::from_value) {
            Some(Ok(settings)) => {
                ops::set_settings(app, settings);
                json!("ok")
            }
            _ => json!({"error": "bad settings"}),
        },
        "page_eval" => {
            let out = dir.to_owned();
            let label = step.clone();
            pages::evaluate(
                app,
                id(),
                text(step, "js").unwrap_or("null").to_owned(),
                move |result| write_out(&out, &json!({"step": label, "async": result})),
            );
            json!("queued")
        }
        "chrome_eval" => {
            let js = text(step, "js").unwrap_or_default().to_owned();
            match app.get_webview_window(MAIN_WINDOW) {
                Some(window) => reply(window.eval(&js).map_err(|e| e.to_string())),
                None => json!({"error": "no window"}),
            }
        }
        "orientation" => {
            let landscape = text(step, "value") == Some("landscape");
            on_main(app, move |_| rotate(landscape));
            std::thread::sleep(Duration::from_millis(1500));
            json!({"requested": true, "error": *ROTATE_ERROR.lock().unwrap_or_else(|p| p.into_inner())})
        }
        "sleep" => {
            let ms = step
                .get("ms")
                .and_then(Value::as_u64)
                .unwrap_or(500)
                .min(60_000);
            std::thread::sleep(Duration::from_millis(ms));
            json!("slept")
        }
        "files" => json!(list(dir)),
        "gestures" => {
            let out = dir.to_owned();
            let label = step.clone();
            pages::gestures(app, id(), move |found| {
                write_out(&out, &json!({"step": label, "async": found}));
            });
            json!("queued")
        }
        "find" => reply(ops::find(app, id())),
        "swipes" => {
            let on = step.get("value").and_then(Value::as_bool).unwrap_or(true);
            pages::set_swipes(app, id(), on);
            json!("set")
        }
        "dismiss" => {
            on_main(app, |_| dismiss());
            std::thread::sleep(Duration::from_millis(800));
            json!("dismissed")
        }
        "share" => reply(ops::share(app, id())),
        "blocking" => json!(super::blocking::status()),
        "pencil_test" => reply(ops::open_pencil_test(app)),
        "pencil" => {
            let phase = match text(step, "phase") {
                Some("began") => Phase::Began,
                Some("changed") => Phase::Changed,
                Some("cancelled") => Phase::Cancelled,
                _ => Phase::Ended,
            };
            let number =
                |key: &str, default: f64| step.get(key).and_then(Value::as_f64).unwrap_or(default);
            let (roll, z) = (number("roll", 0.0), number("z", 0.3));
            let pose =
                |key: &str| point(step.get(key)?).map(|(x, y)| pencil::FakePose { x, y, roll, z });
            match text(step, "kind") {
                Some("hover") => {
                    let Some(pose) = pose("point") else {
                        return json!({"error": "no point"});
                    };
                    let altitude = number("altitude", 0.8);
                    on_main(app, move |app| {
                        pencil_page::fake_hover(app, phase, pose, altitude)
                    });
                }
                Some("sample") => {
                    let points: Vec<(f64, f64)> = step
                        .get("points")
                        .and_then(Value::as_array)
                        .map(|list| list.iter().filter_map(point).collect())
                        .unwrap_or_default();
                    let age = number("age", 0.0);
                    on_main(app, move |app| {
                        pencil_page::fake_samples(app, phase, &points, roll, age)
                    });
                }
                kind => {
                    let kind = if kind == Some("squeeze") {
                        Kind::Squeeze
                    } else {
                        Kind::Tap
                    };
                    let hover = pose("hover");
                    on_main(app, move |app| pencil::fake(app, kind, phase, hover));
                }
            }
            json!("sent")
        }
        "pencil_page" => {
            let out = dir.to_owned();
            let label = step.clone();
            on_main(app, move |app| {
                write_out(
                    &out,
                    &json!({"step": label, "async": pencil_page::describe(app)}),
                );
            });
            json!("queued")
        }
        // The floating navigation button and the page host. Each acts as the
        // person would: a press of the button (tap, Space, VoiceOver), a
        // page shortcut sent through the host's key command action, a drag
        // that ends at `to`, a touch on the page, Apple Pencil down or
        // hovering at `hover`.
        // Two panes side by side (iPad): open a tab or an applet beside the
        // one in front, close the split, and what the divider and the
        // focus ring show.
        "split_beside" => match text(step, "applet") {
            Some(name) => reply(ops::open_applet_beside(app, name)),
            None => reply(ops::open_beside(app, &id())),
        },
        "split_close" => reply(ops::close_split(app)),
        "split_adjust" => {
            let up = step.get("up").and_then(Value::as_bool).unwrap_or(true);
            on_main(app, move |_| super::split_host::fake_adjust(up));
            json!("adjusted")
        }
        "split_touch" => {
            let Some(at) = step.get("at").and_then(point) else {
                return json!({"error": "no point"});
            };
            on_main(app, move |app| super::split_host::fake_touch(app, at));
            json!("touched")
        }
        "split_drag" => {
            let Some(to) = step.get("x").and_then(Value::as_f64) else {
                return json!({"error": "no x"});
            };
            on_main(app, move |app| super::split_host::fake_drag(app, to));
            json!("dragged")
        }
        "split_describe" => {
            let out = dir.to_owned();
            let label = step.clone();
            on_main(app, move |_| {
                let found = super::split_host::describe();
                write_out(&out, &json!({"step": label, "async": found}));
            });
            json!("queued")
        }
        "nav_press" => {
            on_main(app, page_host::fake_press);
            json!("pressed")
        }
        "nav_key" => {
            let shortcut = if text(step, "value") == Some("address") {
                Shortcut::OpenAddress
            } else {
                Shortcut::ToggleNavigation
            };
            on_main(app, move |app| keys::perform(app, shortcut, None));
            json!("sent")
        }
        "nav_drag" => {
            let Some(to) = step.get("to").and_then(point) else {
                return json!({"error": "no point"});
            };
            on_main(app, move |app| page_host::fake_drag(app, to));
            json!("dragged")
        }
        "nav_page_touch" => {
            on_main(app, page_host::fake_page_touch);
            json!("touched")
        }
        "nav_pencil" => {
            let down = step.get("down").and_then(Value::as_bool).unwrap_or(false);
            let hover = step.get("hover").and_then(point);
            on_main(app, move |_| page_host::fake_pencil(down, hover));
            json!("set")
        }
        "nav_describe" => {
            let out = dir.to_owned();
            let label = step.clone();
            on_main(app, move |app| {
                let mut found = page_host::describe();
                let chain = pages::active_view(app).map(|web| keys::chain_reaches_host(&web));
                if let Some(object) = found.as_object_mut() {
                    object.insert("pageChainReachesHost".into(), json!(chain));
                }
                write_out(&out, &json!({"step": label, "async": found}));
            });
            json!("queued")
        }
        // Keyboard shortcuts as their action runs them, bypassing UIKit's
        // key handling (the real keys go through `idb ui key`).
        "shortcut" => {
            let Some(shortcut) = text(step, "value").and_then(Shortcut::from_id) else {
                return json!({"error": "unknown shortcut"});
            };
            on_main(app, move |app| keys::perform(app, shortcut, None));
            std::thread::sleep(Duration::from_millis(300));
            json!("performed")
        }
        // The key commands, the menu mode, what can act and where the focus is.
        "keys" => {
            let out = dir.to_owned();
            let label = step.clone();
            on_main(app, move |app| {
                write_out(&out, &json!({"step": label, "async": keys::describe(app)}));
            });
            json!("queued")
        }
        // "menu": the shortcuts in the main menu (iPadOS 26 and later);
        // "responder": the host's key commands, as before iPadOS 26.
        "key_mode" => {
            let ours = text(step, "value") != Some("responder");
            on_main(app, move |_| keys::install_main_menu(ours));
            json!("set")
        }
        "focus" => {
            match text(step, "value") {
                Some("chrome") => on_main(app, |_| keys::focus_chrome()),
                Some("page") => pages::focus_active(app),
                _ => on_main(app, keys::ensure_focus),
            }
            std::thread::sleep(Duration::from_millis(300));
            json!("focused")
        }
        "page_state" => {
            let out = dir.to_owned();
            let label = step.clone();
            pages::page_state(app, id(), move |found| {
                write_out(&out, &json!({"step": label, "async": found}));
            });
            json!("queued")
        }
        "link_menu" => {
            let url = text(step, "url")
                .unwrap_or("https://example.com/")
                .to_owned();
            let out = dir.to_owned();
            let label = step.clone();
            on_main(app, move |app| {
                write_out(
                    &out,
                    &json!({"step": label, "async": ui::link_menu_titles(app, &url)}),
                );
            });
            json!("queued")
        }
        "open_background" => reply(ops::open_background(
            app,
            text(step, "url").unwrap_or("https://example.com/"),
            false,
        )),
        "keyboard_test" => reply(ops::open_keyboard_test(app)),
        "zoom" => {
            let scale = step.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
            on_main(app, move |app| pencil_page::zoom(app, scale));
            json!("set")
        }
        other => json!({"error": format!("unknown op {other}")}),
    }
}

/// `[x, y]` as two numbers.
fn point(value: &Value) -> Option<(f64, f64)> {
    let pair = value.as_array()?;
    Some((pair.first()?.as_f64()?, pair.get(1)?.as_f64()?))
}

fn list(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| {
                    use std::os::unix::fs::PermissionsExt;
                    let path: PathBuf = entry.path();
                    let mode = entry.metadata().map_or(0, |m| m.permissions().mode());
                    format!("{:o} {}", mode & 0o777, path.display())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Taps the button titled `title` of the app alert on top, as a person
/// would, and returns the alert's title and message; null when no alert or
/// no such button shows.
fn tap_alert(app: &AppHandle, title: &str) -> Value {
    let Some(top) = scene::front_window(app).and_then(|window| ui::window_presenter(&window))
    else {
        return Value::Null;
    };
    let Some(alerts) = AnyClass::get(c"UIAlertController") else {
        return Value::Null;
    };
    // SAFETY: documented UIAlertController and UIAlertAction calls, and
    // UIAlertAction's `handler` getter, which returns the block it was made
    // with; on the main thread.
    unsafe {
        let is_alert: bool = msg_send![&*top, isKindOfClass: alerts];
        if !is_alert {
            return Value::Null;
        }
        let alert_title: Option<Retained<NSString>> = msg_send![&*top, title];
        let message: Option<Retained<NSString>> = msg_send![&*top, message];
        let shown = json!({
            "title": alert_title.map(|text| text.to_string()),
            "message": message.map(|text| text.to_string()),
        });
        let actions: Retained<AnyObject> = msg_send![&*top, actions];
        let count: usize = msg_send![&*actions, count];
        for index in 0..count {
            let action: Retained<AnyObject> = msg_send![&*actions, objectAtIndex: index];
            let label: Option<Retained<NSString>> = msg_send![&*action, title];
            if label.is_none_or(|label| label.to_string() != title) {
                continue;
            }
            let handler: *mut Block<dyn Fn(NonNull<AnyObject>)> = msg_send![&*action, handler];
            let () = msg_send![
                &*top,
                dismissViewControllerAnimated: false,
                completion: std::ptr::null::<Block<dyn Fn()>>()
            ];
            if let Some(handler) = handler.as_ref() {
                handler.call((NonNull::from(&*action),));
            }
            return shown;
        }
        Value::Null
    }
}

/// Dismisses whatever is presented over the window, as the system may.
fn dismiss() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: documented UIKit calls with their documented argument types,
    // on the main thread.
    unsafe {
        let application = UIApplication::sharedApplication(mtm);
        let scenes: Retained<AnyObject> = msg_send![&*application, connectedScenes];
        let scene: Option<Retained<AnyObject>> = msg_send![&*scenes, anyObject];
        let Some(scene) = scene else {
            return;
        };
        let windows: Retained<AnyObject> = msg_send![&*scene, windows];
        let window: Option<Retained<AnyObject>> = msg_send![&*windows, firstObject];
        let Some(window) = window else {
            return;
        };
        let root: Option<Retained<AnyObject>> = msg_send![&*window, rootViewController];
        if let Some(root) = root {
            let () = msg_send![
                &*root,
                dismissViewControllerAnimated: false,
                completion: std::ptr::null::<block2::Block<dyn Fn()>>()
            ];
        }
    }
}

static ROTATE_ERROR: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Asks the window scene to turn, as turning the device would.
fn rotate(landscape: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(class) = AnyClass::get(c"UIWindowSceneGeometryPreferencesIOS") else {
        return;
    };
    // UIInterfaceOrientationMask: portrait 1 << 1, landscape (1 << 3) | (1 << 4).
    let mask: usize = if landscape { 24 } else { 2 };
    // The error reported is this request's, not an older one's.
    ROTATE_ERROR
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
    // SAFETY: documented UIKit calls with their documented argument types,
    // on the main thread.
    unsafe {
        let preferences: Retained<AnyObject> =
            msg_send![msg_send![class, alloc], initWithInterfaceOrientations: mask];
        let application = UIApplication::sharedApplication(mtm);
        let scenes: Retained<AnyObject> = msg_send![&*application, connectedScenes];
        let scene: Option<Retained<AnyObject>> = msg_send![&*scenes, anyObject];
        if let Some(scene) = scene {
            let handler = block2::RcBlock::new(|error: *mut NSError| {
                if let Some(error) = Retained::retain(error) {
                    *ROTATE_ERROR.lock().unwrap_or_else(|p| p.into_inner()) =
                        error.localizedDescription().to_string();
                }
            });
            let () = msg_send![&*scene, requestGeometryUpdateWithPreferences: &*preferences, errorHandler: &*handler];
        }
    }
}
