//! The worker that carries a pairing through the Mac's approval: it asks,
//! shows the code, asks again with a growing pause, and keeps the pairing
//! only once the Mac approved it. The steps are in [`crate::approval`]; the
//! links are never logged.

use std::sync::atomic::{AtomicU64, Ordering};

use tauri::{AppHandle, Manager};
use zephium_sync::auth;

use super::{emit_notice, emit_state, Shared};
use crate::approval::{self, Ended, PendingPairing, Step, Tailnet};
use crate::backend;
use crate::pairing;
use crate::schedule::Trigger;

/// Bumped by every new pairing and every cancel: a worker whose number is
/// old stops at its next step.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Starts carrying `pending` through the Mac's approval, replacing any
/// pairing that was waiting.
pub(crate) fn start(app: &AppHandle, pending: &PendingPairing) {
    let Some(link) = pending.scanned() else {
        return;
    };
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let shared = app.state::<Shared>();
        let status = match pending.code() {
            Some(code) => approval::status(
                &link,
                &Step::Waiting {
                    code: Some(code),
                    problem: None,
                },
            ),
            None => Some(approval::asking_status(&link)),
        };
        shared.model().sync.pairing = status;
    }
    emit_state(app);
    let worker = app.clone();
    let model = super::device_model();
    let spawned = std::thread::Builder::new()
        .name("zephium-pairing".into())
        .spawn(move || run(&worker, generation, &Tailnet { model }));
    if let Err(error) = spawned {
        eprintln!("zephium-mobile: pairing thread not started: {error}");
    }
}

/// Forgets a pairing that waits or ended, and what Settings showed for it.
/// One that still waits is withdrawn on the Mac too, so the owner cannot
/// approve a device that no longer asks.
pub(crate) fn cancel(app: &AppHandle) -> Result<(), String> {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    let shared = app.state::<Shared>();
    if let Some(files) = shared.files() {
        let waiting = files.pending();
        files.clear_pending().map_err(|error| error.to_string())?;
        if let Some(pending) = waiting {
            withdraw(pending);
        }
    }
    shared.model().sync.pairing = None;
    emit_state(app);
    Ok(())
}

/// Tells the Mac once, off the main thread; the Mac drops a request it
/// never hears about at its deadline.
fn withdraw(pending: PendingPairing) {
    let spawned = std::thread::Builder::new()
        .name("zephium-withdraw".into())
        .spawn(move || {
            if let Err(error) = approval::withdraw(&pending, &Tailnet { model: None }) {
                eprintln!("zephium-mobile: the pairing was not withdrawn on the Mac: {error}");
            }
        });
    if let Err(error) = spawned {
        eprintln!("zephium-mobile: withdraw thread not started: {error}");
    }
}

fn current(generation: u64) -> bool {
    GENERATION.load(Ordering::SeqCst) == generation
}

fn run(app: &AppHandle, generation: u64, mac: &Tailnet) {
    let mut attempt = 0u32;
    loop {
        if !current(generation) {
            return;
        }
        let shared = app.state::<Shared>();
        let Some(files) = shared.files() else {
            return;
        };
        let Some(mut pending) = files.pending() else {
            return;
        };
        let Some(link) = pending.scanned() else {
            let _ = files.clear_pending();
            return;
        };
        let before = pending.value.clone();
        let step = approval::step(&mut pending, mac, auth::now_unix());
        if !current(generation) {
            return;
        }
        if pending.value != before {
            if let Err(error) = files.save_pending(&pending) {
                eprintln!("zephium-mobile: the pairing was not kept: {error}");
            }
        }
        match step {
            Step::Approved(linked) => {
                let result = files.finish_pairing(&linked);
                {
                    let mut model = shared.model();
                    match &result {
                        Ok(()) => {
                            let enabled = model.sync.enabled;
                            model.sync = backend::sync_status(Some(&linked), enabled, None, None);
                        }
                        Err(error) => {
                            model.sync.pairing =
                                approval::status(&link, &Step::Ended(Ended::Broken(error.clone())));
                        }
                    }
                }
                emit_state(app);
                if result.is_ok() {
                    emit_notice(app, &pairing::paired_notice(&linked));
                    shared.sync.trigger(Trigger::Paired);
                }
                return;
            }
            Step::Ended(ended) => {
                if let Err(error) = files.clear_pending() {
                    eprintln!("zephium-mobile: the ended pairing was not removed: {error}");
                }
                shared.model().sync.pairing = approval::status(&link, &Step::Ended(ended));
                emit_state(app);
                return;
            }
            waiting @ Step::Waiting { .. } => {
                let status = approval::status(&link, &waiting);
                let changed = {
                    let mut model = shared.model();
                    let changed = model.sync.pairing != status;
                    model.sync.pairing = status;
                    changed
                };
                if changed {
                    emit_state(app);
                }
            }
        }
        std::thread::sleep(approval::poll_delay(attempt));
        attempt = attempt.saturating_add(1);
    }
}
