//! Content blocking: the bundled blocker seed (`cargo xtask
//! materialize-blocker-seed-webkit`, copied into the app by
//! `scripts/content-rules.sh`) as one WebKit content rule list. WebKit
//! compiles it once and keeps it under an identifier named for the seed's
//! digest, so later launches only look it up.

use std::path::PathBuf;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_foundation::{NSArray, NSBundle, NSError, NSString};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};
use tauri::AppHandle;

use super::pages::{self, on_main};

/// Where the build puts the rules inside the app bundle.
const RULES_DIR: &str = "assets/content-rules";
const RULES_FILE: &str = "seed-webkit.json";
const DIGEST_FILE: &str = "seed-webkit.sha256";
const IDENTIFIER_PREFIX: &str = "zephium-seed-";
/// Largest rule file read, in bytes.
const MAX_RULES_BYTES: u64 = 64 * 1024 * 1024;

/// Where the rules stand, for development checks.
static STATUS: Mutex<&str> = Mutex::new("not started");

fn set_status(status: &'static str) {
    *STATUS.lock().unwrap_or_else(|poison| poison.into_inner()) = status;
}

#[cfg(debug_assertions)]
pub(crate) fn status() -> &'static str {
    *STATUS.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn rules_dir() -> Option<PathBuf> {
    let resources = NSBundle::mainBundle().resourcePath()?;
    Some(PathBuf::from(resources.to_string()).join(RULES_DIR))
}

/// Looks the compiled rules up, or compiles them, then hands them to the
/// pages. Missing resources leave blocking off; the reason is logged.
pub(crate) fn start(app: &AppHandle) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(dir) = rules_dir() else {
        return;
    };
    let digest = crate::files::read_bounded(&dir.join(DIGEST_FILE), 128)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|text| text.trim().chars().take(16).collect::<String>())
        .filter(|digest| digest.len() == 16 && digest.chars().all(|c| c.is_ascii_hexdigit()));
    let Some(digest) = digest else {
        eprintln!("zephium-mobile: no content rules in this build; blocking is off");
        set_status("no rules in this build");
        return;
    };
    let identifier = format!("{IDENTIFIER_PREFIX}{digest}");
    // SAFETY: WebKit's shared rule list store, on the main thread.
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
        return;
    };
    remove_stale(&store, &identifier);
    set_status("looking up");
    let app = app.clone();
    let wanted = identifier.clone();
    let found = RcBlock::new(move |list: *mut WKContentRuleList, _error: *mut NSError| {
        // SAFETY: WebKit passes a valid rule list or null.
        match unsafe { Retained::retain(list) } {
            Some(list) => {
                set_status("ready (cached)");
                pages::rules_ready(list);
            }
            None => compile(&app, wanted.clone(), dir.join(RULES_FILE)),
        }
    });
    // SAFETY: an identifier and a block that lives as long as WebKit holds it.
    unsafe {
        store.lookUpContentRuleListForIdentifier_completionHandler(
            Some(&NSString::from_str(&identifier)),
            Some(&found),
        );
    }
}

/// Reads the rule file off the main thread, then has WebKit compile it.
fn compile(app: &AppHandle, identifier: String, path: PathBuf) {
    set_status("reading");
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("zephium-content-rules".into())
        .spawn(move || {
            let Some(json) = crate::files::read_bounded(&path, MAX_RULES_BYTES)
                .and_then(|bytes| String::from_utf8(bytes).ok())
            else {
                eprintln!("zephium-mobile: content rules unreadable; blocking is off");
                set_status("unreadable");
                return;
            };
            set_status("compiling");
            on_main(&app, move |_| {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                // SAFETY: WebKit's shared rule list store, on the main thread.
                let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
                    return;
                };
                let done = RcBlock::new(|list: *mut WKContentRuleList, error: *mut NSError| {
                    // SAFETY: WebKit passes a valid rule list or null, and a
                    // valid error or null.
                    match unsafe { (Retained::retain(list), Retained::retain(error)) } {
                        (Some(list), _) => {
                            set_status("ready (compiled)");
                            pages::rules_ready(list);
                        }
                        (None, Some(error)) => {
                            set_status("compile failed");
                            eprintln!(
                                "zephium-mobile: content rules not compiled: {}",
                                error.localizedDescription()
                            );
                        }
                        (None, None) => {
                            set_status("compile failed");
                            eprintln!("zephium-mobile: content rules not compiled");
                        }
                    }
                });
                // SAFETY: identifier, rule text and a block WebKit retains.
                unsafe {
                    store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                        Some(&NSString::from_str(&identifier)),
                        Some(&NSString::from_str(&json)),
                        Some(&done),
                    );
                }
            });
        });
    if let Err(error) = spawned {
        eprintln!("zephium-mobile: content rules thread not started: {error}");
    }
}

/// Removes rule lists an older build compiled, which only take space.
fn remove_stale(store: &WKContentRuleListStore, current: &str) {
    let current = current.to_owned();
    let listed = RcBlock::new(move |identifiers: *mut NSArray<NSString>| {
        // SAFETY: WebKit passes a valid array of strings or null.
        let Some(identifiers) = (unsafe { Retained::retain(identifiers) }) else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: WebKit's shared rule list store, on the main thread.
        let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
            return;
        };
        for identifier in identifiers.iter() {
            let name = identifier.to_string();
            if name.starts_with(IDENTIFIER_PREFIX) && name != current {
                let removed = RcBlock::new(|_error: *mut NSError| {});
                // SAFETY: an identifier WebKit listed and a block it retains.
                unsafe {
                    store.removeContentRuleListForIdentifier_completionHandler(
                        Some(&identifier),
                        Some(&removed),
                    );
                }
            }
        }
    });
    // SAFETY: a block WebKit retains until it calls it.
    unsafe { store.getAvailableContentRuleListIdentifiers(Some(&listed)) };
}
