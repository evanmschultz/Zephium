//! The sync worker: one thread that syncs with the Mac when the schedule
//! says so. A run is the history sync, then the exchange of spaces and open
//! tabs; a run that only a change started is the exchange alone. A run
//! blocks for at most a few seconds per address tried.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Instant;

use tauri::{AppHandle, Manager};
use zephium_sync::client::PairingLink;

use super::{device_model, emit_notice, emit_state, library, lock, Shared};
use crate::backend::Backend;
use crate::contract::SyncStatus;
use crate::library_sync::{after_history, LinkExchange};
use crate::schedule::{Schedule, Scope, Trigger};

#[derive(Default)]
pub(crate) struct SyncControl {
    triggers: Mutex<Option<Sender<Trigger>>>,
    foreground: AtomicBool,
    /// One run at a time, from the worker or from leaving the front.
    running: Mutex<()>,
}

impl SyncControl {
    pub(crate) fn trigger(&self, trigger: Trigger) {
        if let Some(tx) = lock(&self.triggers).as_ref() {
            let _ = tx.send(trigger);
        }
    }

    pub(crate) fn foreground(&self, front: bool) {
        self.foreground.store(front, Ordering::Relaxed);
    }

    fn is_foreground(&self) -> bool {
        self.foreground.load(Ordering::Relaxed)
    }
}

pub(crate) fn start(app: &AppHandle) {
    let (tx, rx) = mpsc::channel();
    *lock(&app.state::<Shared>().sync.triggers) = Some(tx);
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("zephium-sync".into())
        .spawn(move || {
            let mut schedule = Schedule::default();
            loop {
                let front = app.state::<Shared>().sync.is_foreground();
                let trigger = match rx.recv_timeout(schedule.wait(Instant::now(), front)) {
                    // A change goes a little later, with any that follow it.
                    Ok(Trigger::Changed) => {
                        schedule.changed(Instant::now());
                        continue;
                    }
                    Ok(trigger) => trigger,
                    Err(RecvTimeoutError::Timeout) => match schedule.due(Instant::now(), front) {
                        Some(trigger) => trigger,
                        None => continue,
                    },
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let shared = app.state::<Shared>();
                let backend = shared.backend();
                // History opens first; until then only a change can go.
                if backend.is_none() && trigger.scope() == Scope::Full {
                    continue;
                }
                let link = shared.files().and_then(|files| files.link());
                let enabled = shared.model().sync.enabled;
                let front = shared.sync.is_foreground();
                if schedule.should_run(trigger, Instant::now(), link.is_some(), enabled, front) {
                    if let Some(link) = link {
                        run(&app, backend.as_deref(), &link, trigger.scope());
                    }
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("zephium-mobile: sync thread not started: {error}");
    }
}

/// Syncs once, if paired and on, as the app leaves the front. Blocks.
pub(crate) fn run_leaving(app: &AppHandle, backend: &Backend) {
    let shared = app.state::<Shared>();
    let link = shared.files().and_then(|files| files.link());
    let enabled = shared.model().sync.enabled;
    if let (Some(link), true) = (link, enabled) {
        run(app, Some(backend), &link, Scope::Full);
    }
}

/// Syncs once and shows the result: history (for [`Scope::Full`]), then
/// spaces and open tabs, unless the history sync found the Mac out of
/// reach or unwilling.
pub(crate) fn run(
    app: &AppHandle,
    backend: Option<&Backend>,
    link: &PairingLink,
    scope: Scope,
) -> SyncStatus {
    let shared = app.state::<Shared>();
    let (history, exchanged) = {
        let _running = lock(&shared.sync.running);
        let history = match (scope, backend) {
            (Scope::Full, Some(backend)) => Some(backend.sync(link)),
            _ => None,
        };
        let exchanged = match shared.library() {
            Some(service) if history.as_ref().is_none_or(after_history) => {
                let kind = device_model();
                let now = zephium_sync::auth::now_unix();
                Some(service.sync(&mut LinkExchange { link }, kind.as_deref(), now))
            }
            _ => None,
        };
        (history, exchanged)
    };
    let status = {
        let mut model = shared.model();
        match history {
            Some(Ok(report)) => {
                model.sync.last_sync_at = Some(report.synced_at);
                model.sync.last_error = None;
            }
            Some(Err(error)) => model.sync.last_error = Some(error.to_string()),
            None => {}
        }
        model.sync.clone()
    };
    if let (Some(Ok(outcome)), Some(service)) = (exchanged, shared.library()) {
        library::apply(app, service, outcome.effects);
        for notice in &outcome.notices {
            emit_notice(app, notice);
        }
        if outcome.resend {
            shared.sync.trigger(Trigger::Changed);
        }
    }
    emit_state(app);
    library::emit_library(app);
    status
}
