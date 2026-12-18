//! One sync round of one applet with its server:
//!
//! 1. blobs this device made and the server lacks are uploaded (before the
//!    entries that may name them);
//! 2. this device's unsent entries are pushed in batches; each is marked
//!    sent only when the server's signed answer lists its id;
//! 3. entries of other devices are pulled after the kept cursor and kept
//!    with the new cursor in one transaction, until the server has no more.
//!
//! A round first takes over entries an older pairing left unsent (see
//! [`Store::repair`]), so a pairing change the app did not finish never stops
//! the pushes. A pull the server answers with a signed 400 for a kept cursor
//! (its log was replaced or restored) reads once more from the start.
//!
//! Any failure ends the round and is recorded; nothing it touched is lost,
//! and the next round starts over from what is on disk. An unsigned 401 is
//! "not accepted": nothing counts as sent, and the next round signs afresh.

use std::sync::Mutex;
use std::time::Duration;

use zephium_sync::auth;

use super::link::AppletLink;
use super::net::{Limits, Transport};
use super::store::{Status, Store, StoreError, MAX_BLOB_BYTES};
use super::wire::{self, Answer, MAX_HASHES, MAX_PUSH_ENTRIES};
use super::Clock;

/// Payload bytes one push carries at most (the server takes 32 MiB).
const PUSH_BYTES: usize = 8 * 1024 * 1024;
/// Pull pages one round reads at most; the next round goes on.
const MAX_PULL_PAGES: usize = 40;
/// Push batches one round sends at most.
const MAX_PUSH_BATCHES: usize = 40;
const JSON_LIMITS: Limits = Limits {
    max_response_bytes: 64 * 1024 * 1024,
    deadline: Duration::from_secs(60),
};
const BLOB_LIMITS: Limits = Limits {
    max_response_bytes: MAX_BLOB_BYTES + 1024,
    deadline: Duration::from_secs(180),
};

/// Why a round ended early, in words for the page and Settings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error("{0}")]
    Net(String),
    #[error("the applet's server did not accept this device; check that it is still paired and that this device's clock is right")]
    NotAccepted,
    #[error("the applet's server answered without its signature (status {0})")]
    Unsigned(u16),
    #[error("the applet's server refused the sync ({0}): {1}")]
    Refused(u16, String),
    #[error("{0}")]
    Wire(String),
    #[error("the applet's server refused {count} change(s) as malformed; they stay on this device: {message}")]
    EntriesRefused { count: usize, message: String },
    #[error("{0}")]
    Store(String),
}

impl From<StoreError> for SyncError {
    fn from(error: StoreError) -> Self {
        Self::Store(error.to_string())
    }
}

/// What a round did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub pushed: usize,
    /// Entries the server refused as malformed in this round.
    pub refused: usize,
    pub pulled: usize,
    pub blobs_sent: usize,
}

fn lock(store: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Sends one signed request and reads its signed answer's body; any status
/// but 200 ends the round.
fn exchange(
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
    method: &str,
    target: String,
    body: Vec<u8>,
    limits: Limits,
) -> Result<(u16, Vec<u8>), SyncError> {
    let now_s = i64::try_from(clock.now_ms() / 1000).unwrap_or(i64::MAX);
    let nonce = auth::new_id().map_err(|e| SyncError::Net(e.to_string()))?;
    let request = wire::signed_request(link, method, target.clone(), body, now_s, &nonce);
    let response = transport
        .send(&link.base, &request, limits)
        .map_err(|e| SyncError::Net(e.to_string()))?;
    let now_s = i64::try_from(clock.now_ms() / 1000).unwrap_or(i64::MAX);
    match wire::read_answer(link, &target, &response, now_s) {
        Answer::Signed { status, body } => Ok((status, body)),
        Answer::NotAccepted => Err(SyncError::NotAccepted),
        Answer::Unsigned { status } => Err(SyncError::Unsigned(status)),
    }
}

fn ok_body(answer: (u16, Vec<u8>)) -> Result<Vec<u8>, SyncError> {
    match answer {
        (200, body) => Ok(body),
        (status, body) => {
            let text: String = String::from_utf8_lossy(&body)
                .trim()
                .chars()
                .take(200)
                .collect();
            Err(SyncError::Refused(status, text))
        }
    }
}

/// One round. The store's lock is held only for disk work, never across
/// the network, so the page keeps writing while a round runs.
pub fn round(
    store: &Mutex<Store>,
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
) -> Result<Report, SyncError> {
    let mut report = Report::default();
    {
        let mut guard = lock(store);
        if guard.needs_repair(&link.device)? {
            guard.repair(&link.device)?;
        }
    }
    push_blobs(store, link, transport, clock, &mut report)?;
    let refusal = push_entries(store, link, transport, clock, &mut report)?;
    pull(store, link, transport, clock, &mut report)?;
    match refusal {
        Some(message) => Err(SyncError::EntriesRefused {
            count: report.refused,
            message,
        }),
        None => Ok(report),
    }
}

/// [`round`], then its outcome recorded; returns the status after it.
pub fn round_and_record(
    store: &Mutex<Store>,
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
) -> (Result<Report, SyncError>, Status) {
    let result = round(store, link, transport, clock);
    let mut guard = lock(store);
    let recorded = match &result {
        Ok(_) => guard.record_round(Ok(clock.now_ms())),
        Err(error) => guard.record_round(Err(&error.to_string())),
    };
    if let Err(error) = recorded {
        eprintln!("zephium-mobile: an applet's sync state was not kept: {error}");
    }
    let status = guard.status().unwrap_or_default();
    (result, status)
}

fn push_blobs(
    store: &Mutex<Store>,
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
    report: &mut Report,
) -> Result<(), SyncError> {
    let hashes = lock(store).unsent_blobs(MAX_HASHES)?;
    if hashes.is_empty() {
        return Ok(());
    }
    let answer = exchange(
        link,
        transport,
        clock,
        "POST",
        "/sync/blobs/missing".into(),
        wire::missing_body(&hashes),
        JSON_LIMITS,
    )?;
    let missing = wire::read_missing_reply(&ok_body(answer)?).map_err(SyncError::Wire)?;
    for hash in &hashes {
        if missing.contains(hash) {
            let Some(bytes) = lock(store).get_blob(hash)? else {
                // The file is gone or damaged: nothing to send. It stays
                // unsent so the loss shows in the pending count.
                continue;
            };
            let target = format!("/sync/blob/{hash}");
            let answer = exchange(link, transport, clock, "PUT", target, bytes, BLOB_LIMITS)?;
            wire::read_blob_reply(&ok_body(answer)?, hash).map_err(SyncError::Wire)?;
            report.blobs_sent += 1;
        }
        lock(store).mark_blob_sent(hash)?;
    }
    Ok(())
}

/// Whether the server refused a push as malformed (a bad body, or one over
/// its size): the entries' fault, not the network's or the server's state.
fn refuses_entries(status: u16) -> bool {
    matches!(status, 400 | 413)
}

/// Pushes one batch; returns the server's refusal text when it refused the
/// batch as malformed.
fn push_batch(
    store: &Mutex<Store>,
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
    batch: &[wire::Entry],
    report: &mut Report,
) -> Result<Option<String>, SyncError> {
    let answer = exchange(
        link,
        transport,
        clock,
        "POST",
        "/sync/push".into(),
        wire::push_body(link, batch),
        JSON_LIMITS,
    )?;
    if refuses_entries(answer.0) {
        return Ok(Some(
            String::from_utf8_lossy(&answer.1)
                .trim()
                .chars()
                .take(200)
                .collect(),
        ));
    }
    let have = wire::read_push_reply(&ok_body(answer)?).map_err(SyncError::Wire)?;
    let sent: Vec<String> = batch
        .iter()
        .map(|e| e.id.clone())
        .filter(|id| have.contains(id))
        .collect();
    report.pushed += lock(store).mark_sent(&sent)?;
    if sent.len() < batch.len() {
        return Err(SyncError::Wire(
            "the server did not keep every entry sent; they stay to be sent again".into(),
        ));
    }
    Ok(None)
}

/// Pushes this device's unsent entries. A batch the server refuses as
/// malformed is sent again one entry at a time, so only the entry at fault
/// is set aside (kept, marked refused) and the rest go through. Returns the
/// last refusal's text, if any.
fn push_entries(
    store: &Mutex<Store>,
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
    report: &mut Report,
) -> Result<Option<String>, SyncError> {
    let mut refusal = None;
    for _ in 0..MAX_PUSH_BATCHES {
        // Only this pairing's device's entries: never sent under a device
        // that did not make them.
        let batch = lock(store).unsent(&link.device, MAX_PUSH_ENTRIES, PUSH_BYTES)?;
        if batch.is_empty() {
            break;
        }
        if push_batch(store, link, transport, clock, &batch, report)?.is_none() {
            continue;
        }
        for entry in &batch {
            if let Some(why) = push_batch(
                store,
                link,
                transport,
                clock,
                std::slice::from_ref(entry),
                report,
            )? {
                lock(store).mark_refused(&entry.id)?;
                report.refused += 1;
                refusal = Some(why);
            }
        }
    }
    Ok(refusal)
}

fn pull(
    store: &Mutex<Store>,
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
    report: &mut Report,
) -> Result<(), SyncError> {
    let mut started_over = false;
    for _ in 0..MAX_PULL_PAGES {
        let cursor = lock(store).cursor();
        let target = wire::pull_target(link, &cursor);
        let answer = exchange(
            link,
            transport,
            clock,
            "GET",
            target,
            Vec::new(),
            JSON_LIMITS,
        )?;
        if answer.0 == 400 && !cursor.is_empty() && !started_over {
            // The server does not know the kept cursor: read from the start.
            lock(store).forget_cursor()?;
            started_over = true;
            continue;
        }
        let reply = wire::read_pull_reply(&ok_body(answer)?).map_err(SyncError::Wire)?;
        report.pulled += lock(store).take_pulled(&reply.entries, &reply.cursor)?;
        if !reply.more || reply.entries.is_empty() {
            return Ok(());
        }
    }
    Ok(())
}

/// Fetches a blob another device made, checks it against its name, and
/// keeps it. `None` when the server does not have it.
pub fn fetch_blob(
    store: &Mutex<Store>,
    link: &AppletLink,
    transport: &dyn Transport,
    clock: &dyn Clock,
    hash: &str,
) -> Result<Option<Vec<u8>>, SyncError> {
    let answer = exchange(
        link,
        transport,
        clock,
        "GET",
        format!("/sync/blob/{hash}"),
        Vec::new(),
        BLOB_LIMITS,
    )?;
    match answer {
        (404, _) => Ok(None),
        answer => {
            let bytes = ok_body(answer)?;
            lock(store).take_pulled_blob(hash, &bytes)?;
            Ok(Some(bytes))
        }
    }
}
