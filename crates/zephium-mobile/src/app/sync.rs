//! The sync worker: one thread that syncs with the Mac when the schedule
//! says so. A run blocks for at most a few seconds per address tried.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Instant;

use tauri::{AppHandle, Manager};
use zephium_sync::client::PairingLink;

use super::{emit_state, lock, Shared};
use crate::backend::Backend;
use crate::contract::SyncStatus;
use crate::schedule::{Schedule, Trigger, PERIOD};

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
                let trigger = match rx.recv_timeout(PERIOD) {
                    Ok(trigger) => trigger,
                    Err(RecvTimeoutError::Timeout) => Trigger::Periodic,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let shared = app.state::<Shared>();
                let Some(backend) = shared.backend() else {
                    continue;
                };
                let link = shared.files().and_then(|files| files.link());
                let enabled = shared.model().sync.enabled;
                let front = shared.sync.is_foreground();
                if schedule.should_run(trigger, Instant::now(), link.is_some(), enabled, front) {
                    if let Some(link) = link {
                        run(&app, &backend, &link);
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
        run(app, backend, &link);
    }
}

/// Syncs once and shows the result.
pub(crate) fn run(app: &AppHandle, backend: &Backend, link: &PairingLink) -> SyncStatus {
    let shared = app.state::<Shared>();
    let result = {
        let _running = lock(&shared.sync.running);
        backend.sync(link)
    };
    let status = {
        let mut model = shared.model();
        match result {
            Ok(report) => {
                model.sync.last_sync_at = Some(report.synced_at);
                model.sync.last_error = None;
            }
            Err(error) => model.sync.last_error = Some(error.to_string()),
        }
        model.sync.clone()
    };
    emit_state(app);
    status
}
