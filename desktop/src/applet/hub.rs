//! The applet hub on the Mac: the paired applets, their stores and copies,
//! the door's calls, the sync worker, pairing and removal. A port of the
//! iPhone's `zephium-mobile/src/app/applet_host.rs` without UIKit; the logic
//! is the shared `zephium_applet` crate.
//!
//! Threads: door calls run in order on one thread, so a page's appends land
//! in the order it made them; sync rounds run on another; a page request, a
//! blob fetched for a page, and a first fetch of an applet's files each get
//! a short-lived thread of their own, a few at a time; a streamed outside
//! answer gets a thread of its own, at most `connections::MAX_STREAMS`.
//!
//! On the Mac each applet has at most one view, so a view is named by its
//! applet: the "tab" of the shared crate's words is the applet's name.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, WebviewWindow};
use wry::http::{Request as HttpRequest, Response as HttpResponse};
use wry::RequestAsyncResponder;
use zephium_applet::calls::{self, Bucket, Call, CallId, Slots, SINCE_BYTES};
use zephium_applet::connections::usage::{CapsChange, Metered, UsageScan};
use zephium_applet::connections::{
    self, Connection, ConnectionFile, ConnectionInfo, Key, KeyStore, Meter, OutsideRequest, Streams,
};
use zephium_applet::copy::{offline_page, Copy, Updated};
use zephium_applet::link::{self, AppletLink};
use zephium_applet::net::Https;
use zephium_applet::registry::{Opened, Registry};
use zephium_applet::store::{Status, Store};
use zephium_applet::{self as bridge, sync, AppletInfo, Clock, DeviceClock, SystemClock};

use super::keychain::Keychain;
use super::{
    door, rules, AppletConnection, AppletDone, AppletPairing, AppletSummary, AppletSynced,
    AppletUsage,
};

/// How often an open applet syncs.
const PERIOD: Duration = Duration::from_secs(180);
/// Page requests and blob fetches running at once, at most.
const MAX_SIDE_CALLS: usize = 4;
/// Non-streamed outside requests running at once, at most: slots of their
/// own, so slow outside answers never hold up the applet's own server.
const MAX_OUTSIDE_CALLS: usize = 4;
/// How long Sync now waits for its round before it answers.
const SYNC_NOW_WAIT: Duration = Duration::from_secs(600);

type Reply<T> = Result<T, String>;
type Done = Box<dyn FnOnce(Result<(), String>, Status) + Send>;

enum Job {
    /// One round for one applet; `done` hears how it ended.
    Round(String, Option<Done>),
}

struct DoorJob {
    generation: u64,
    name: String,
    text: String,
    limited: bool,
}

/// One opened applet.
struct Applet {
    link: Mutex<AppletLink>,
    store: Mutex<Store>,
    copy: Copy,
    /// Its outside AI connections; the lock keeps one change at a time.
    connections: Mutex<ConnectionFile>,
    /// Today's use of each connection, against its caps.
    meter: Meter,
}

#[derive(Default)]
pub(super) struct AppletState {
    hub: OnceLock<Arc<Hub>>,
}

struct Hub {
    registry: Registry,
    /// The applet folder, `<data_dir>/applets`.
    folder: std::path::PathBuf,
    /// The applets opened now; pairing and removing go through it.
    applets: Opened<Applet>,
    syncing: Mutex<HashSet<String>>,
    fetching: Mutex<HashSet<String>>,
    /// Applets whose view shows their page now.
    shown: Mutex<HashSet<String>>,
    jobs: Mutex<Option<Sender<Job>>>,
    calls: Mutex<Option<Sender<DoorJob>>>,
    /// Page requests and blob fetches to the applet's own server.
    side_calls: Arc<Slots>,
    /// Non-streamed outside requests.
    outside_calls: Arc<Slots>,
    /// Where connection keys are kept.
    keys: Arc<dyn KeyStore>,
    /// Streamed outside answers under way.
    streams: Mutex<Streams>,
    /// Each applet's outside request rate.
    outside: Mutex<HashMap<String, Bucket>>,
    /// A pairing dialog is on screen.
    asking: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn hub(app: &AppHandle) -> Option<Arc<Hub>> {
    app.try_state::<AppletState>()?.hub.get().cloned()
}

/// Seconds on a clock that only goes forward, for the rate buckets.
pub(super) fn uptime() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Runs `work` on the main thread, where views and doors live.
pub(super) fn on_main(app: &AppHandle, work: impl FnOnce(&AppHandle) + Send + 'static) {
    let main = app.clone();
    if let Err(error) = app.run_on_main_thread(move || work(&main)) {
        eprintln!("applets: main-thread work not queued: {error}");
    }
}

fn summary(info: AppletInfo) -> AppletSummary {
    let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
    AppletSummary {
        name: info.name,
        server: info.server,
        last_sync_at: info.last_sync_at,
        last_error: info.last_error,
        pending_entries: count(info.pending_entries),
        pending_blobs: count(info.pending_blobs),
        syncing: info.syncing,
        ready: info.ready,
        resume: false,
        beside: None,
    }
}

/// The connections as Settings shows them: caps and today's use, never a
/// key.
fn connection_views(applet: &Applet, list: &[Connection]) -> Vec<AppletConnection> {
    list.iter()
        .map(|c| ConnectionInfo::with_usage(c, &applet.meter, &DeviceClock))
        .map(connection_view)
        .collect()
}

fn connection_view(info: ConnectionInfo) -> AppletConnection {
    AppletConnection {
        name: info.name,
        base: info.base,
        token_cap: info.token_cap,
        request_cap: info.request_cap,
        usage: info.usage.map(|usage| AppletUsage {
            tokens_today: usage.tokens_today,
            requests_today: usage.requests_today,
            token_cap: usage.token_cap,
            request_cap: usage.request_cap,
            resets_at: usage.resets_at,
        }),
    }
}

impl Hub {
    /// The opened applet `name`, opening its store when needed.
    fn applet(&self, name: &str) -> Reply<Arc<Applet>> {
        self.applets.get_or_open(name, |paired, paths| {
            let store = Store::open(&paths).map_err(|e| e.to_string())?;
            Ok(Applet {
                link: Mutex::new(paired.link),
                store: Mutex::new(store),
                copy: Copy::new(&paths.copy(), name),
                connections: Mutex::new(ConnectionFile::new(paths.root())),
                meter: Meter::new(paths.root()),
            })
        })
    }

    /// The person asked for a sync: entries the server refused go again.
    fn retry_refused(&self, applet: &Applet) {
        if let Err(error) = lock(&applet.store).retry_refused() {
            eprintln!("applets: refused entries not set to go again: {error}");
        }
    }

    fn info(&self, name: &str) -> Option<AppletInfo> {
        let paired = self.registry.get(name)?;
        let (status, ready) = match self.applet(name) {
            Ok(applet) => (
                lock(&applet.store).status().unwrap_or_default(),
                applet.copy.current().is_some(),
            ),
            Err(_) => (Status::default(), false),
        };
        Some(AppletInfo {
            name: name.to_owned(),
            server: paired.link.base.authority(),
            last_sync_at: status.last_sync_ms,
            last_error: status.last_error,
            pending_entries: status.pending_entries,
            pending_blobs: status.pending_blobs,
            syncing: lock(&self.syncing).contains(name),
            ready,
        })
    }

    fn list(&self) -> Vec<AppletInfo> {
        self.registry
            .list()
            .iter()
            .filter_map(|p| self.info(&p.link.name))
            .collect()
    }

    fn status_json(&self, applet: &Applet) -> Value {
        let link = lock(&applet.link).clone();
        let status = lock(&applet.store).status().unwrap_or_default();
        calls::status_json(&link, &status, lock(&self.syncing).contains(&link.name))
    }

    fn trigger(&self, job: Job) {
        if let Some(tx) = lock(&self.jobs).as_ref() {
            let _ = tx.send(job);
        }
    }
}

/// Makes the hub and starts its threads. Stores go in `<data_dir>/applets`.
pub(super) fn start(app: &AppHandle, data_dir: &Path) {
    app.manage(AppletState::default());
    let registry = Registry::new(data_dir);
    let identifier = app.config().identifier.clone();
    let hub = Arc::new(Hub {
        applets: Opened::new(registry.clone()),
        registry,
        folder: data_dir.join(zephium_applet::registry::APPLETS_DIR),
        syncing: Mutex::new(HashSet::new()),
        fetching: Mutex::new(HashSet::new()),
        shown: Mutex::new(HashSet::new()),
        jobs: Mutex::new(None),
        calls: Mutex::new(None),
        side_calls: Slots::new(MAX_SIDE_CALLS),
        outside_calls: Slots::new(MAX_OUTSIDE_CALLS),
        keys: Arc::new(Keychain::new(&identifier)),
        streams: Mutex::new(Streams::default()),
        outside: Mutex::new(HashMap::new()),
        asking: AtomicBool::new(false),
    });
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let (call_tx, call_rx) = mpsc::channel::<DoorJob>();
    *lock(&hub.jobs) = Some(job_tx);
    *lock(&hub.calls) = Some(call_tx);
    let sweep_hub = hub.clone();
    if app.state::<AppletState>().hub.set(hub).is_err() {
        return;
    }
    // Keys left by a removal that failed halfway go, off the main thread,
    // once a launch. Only this identity's keys are looked at.
    let spawned = std::thread::Builder::new()
        .name("zephium-applet-keys".into())
        .spawn(move || {
            // Not when the list of applets does not read: every key would
            // look left behind.
            if let Err(error) =
                connections::sweep_orphan_keys(sweep_hub.keys.as_ref(), &sweep_hub.registry)
            {
                eprintln!("applets: a left-behind connection key was not removed: {error}");
            }
        });
    if let Err(error) = spawned {
        eprintln!("applets: keys thread not started: {error}");
    }
    let sync_app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("zephium-applet-sync".into())
        .spawn(move || sync_worker(&sync_app, &job_rx));
    if let Err(error) = spawned {
        eprintln!("applets: sync thread not started: {error}");
    }
    let door_app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("zephium-applet-door".into())
        .spawn(move || {
            while let Ok(job) = call_rx.recv() {
                run_call(&door_app, job);
            }
        });
    if let Err(error) = spawned {
        eprintln!("applets: door thread not started: {error}");
    }
}

fn sync_worker(app: &AppHandle, jobs: &mpsc::Receiver<Job>) {
    loop {
        let job = match jobs.recv_timeout(PERIOD) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                let Some(hub) = hub(app) else { continue };
                let shown: Vec<String> = lock(&hub.shown).iter().cloned().collect();
                for name in shown {
                    let _ = run_round(app, &hub, &name);
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let Some(hub) = hub(app) else { continue };
        match job {
            Job::Round(name, done) => {
                let outcome = run_round(app, &hub, &name);
                if let Some(done) = done {
                    let (result, status) = outcome.unwrap_or_else(|e| (Err(e), Status::default()));
                    done(result, status);
                }
            }
        }
    }
}

/// One round for `name`; tells its page how it ended.
fn run_round(app: &AppHandle, hub: &Arc<Hub>, name: &str) -> Reply<(Result<(), String>, Status)> {
    let applet = hub.applet(name)?;
    lock(&hub.syncing).insert(name.to_owned());
    let link = lock(&applet.link).clone();
    let (result, status) = sync::round_and_record(&applet.store, &link, &Https, &SystemClock);
    lock(&hub.syncing).remove(name);
    let mut detail = calls::status_json(&link, &status, false);
    let pulled = result.as_ref().map_or(0, |r| r.pulled);
    detail["pulled"] = json!(pulled);
    door::broadcast(app, name.to_owned(), calls::sync_event_script(&detail));
    Ok((result.map(|_| ()).map_err(|e| e.to_string()), status))
}

/// A page's call, from the main thread: queued for the door thread.
pub(super) fn call(app: &AppHandle, generation: u64, name: String, text: String, limited: bool) {
    let Some(hub) = hub(app) else {
        return;
    };
    if let Some(tx) = lock(&hub.calls).as_ref() {
        let _ = tx.send(DoorJob {
            generation,
            name,
            text,
            limited,
        });
    };
}

fn run_call(app: &AppHandle, job: DoorJob) {
    let Ok((id, call)) = calls::parse(&job.text) else {
        return;
    };
    let (generation, name) = (job.generation, job.name.clone());
    let answer = |result: Result<Value, String>| {
        let script = calls::settle_script(&id, &result);
        door::reply(app, name.clone(), generation, script);
    };
    if job.limited {
        return answer(Err("too many host calls at once; try again shortly".into()));
    }
    let call = match call {
        Ok(call) => call,
        Err(error) => return answer(Err(error)),
    };
    let Some(hub) = hub(app) else {
        return answer(Err("the applet host is not ready".into()));
    };
    let applet = match hub.applet(&job.name) {
        Ok(applet) => applet,
        Err(error) => return answer(Err(error)),
    };
    let clock = SystemClock;
    let result = match call {
        Call::Append { kind, payload, id } => {
            let device = lock(&applet.link).device.clone();
            lock(&applet.store)
                .append(&device, clock.now_ms(), &kind, &payload, id.as_deref())
                .map(|a| json!({"order": a.order, "id": a.id, "device": a.device, "seq": a.seq, "time": a.time}))
                .map_err(|e| e.to_string())
        }
        Call::Since { after, limit } => lock(&applet.store)
            .since(after, limit, SINCE_BYTES)
            .map(|page| {
                let entries: Vec<Value> = page.entries.iter().map(calls::entry_json).collect();
                json!({"entries": entries, "last": page.last, "more": page.more})
            })
            .map_err(|e| e.to_string()),
        Call::BlobPut { bytes } => {
            let size = bytes.len();
            lock(&applet.store)
                .put_blob(&bytes)
                .map(|hash| json!({"hash": hash, "size": size}))
                .map_err(|e| e.to_string())
        }
        Call::BlobGet { hash } => {
            let local = lock(&applet.store).get_blob(&hash);
            match local {
                Ok(Some(bytes)) => Ok(calls::blob_json(Some(&bytes))),
                Ok(None) => {
                    let slots = hub.side_calls.clone();
                    return side_call(app, &slots, job, id.clone(), applet, move |applet| {
                        let link = lock(&applet.link).clone();
                        sync::fetch_blob(&applet.store, &link, &Https, &SystemClock, &hash)
                            .map(|bytes| calls::blob_json(bytes.as_deref()))
                            .map_err(|e| e.to_string())
                    });
                }
                Err(error) => Err(error.to_string()),
            }
        }
        Call::KvGet { key } => lock(&applet.store)
            .kv_get(&key)
            .map(|v| v.unwrap_or(Value::Null))
            .map_err(|e| e.to_string()),
        Call::KvSet { key, value } => lock(&applet.store)
            .kv_set(&key, &value)
            .map(|()| Value::Null)
            .map_err(|e| e.to_string()),
        Call::KvDelete { key } => lock(&applet.store)
            .kv_delete(&key)
            .map(Value::Bool)
            .map_err(|e| e.to_string()),
        Call::SyncStatus => Ok(hub.status_json(&applet)),
        Call::SyncNow => {
            hub.retry_refused(&applet);
            let reply_app = app.clone();
            let reply_hub = hub.clone();
            let reply_applet = applet.clone();
            let (name, id) = (name.clone(), id.clone());
            hub.trigger(Job::Round(
                job.name.clone(),
                Some(Box::new(move |_, _| {
                    let status = reply_hub.status_json(&reply_applet);
                    let script = calls::settle_script(&id, &Ok(status));
                    door::reply(&reply_app, name, generation, script);
                })),
            ));
            return;
        }
        Call::Request(request) => {
            return side_call(
                app,
                &hub.side_calls,
                job,
                id.clone(),
                applet,
                move |applet| {
                    let link = lock(&applet.link).clone();
                    calls::send_api(&link, &Https, &SystemClock, &request)
                },
            );
        }
        Call::ConnectionsList => lock(&applet.connections)
            .load()
            .map(|list| connections::list_json(&list)),
        Call::ConnectionsRequest(request) => {
            let allowed = lock(&hub.outside)
                .entry(job.name.clone())
                .or_insert_with(|| {
                    Bucket::new(connections::REQUEST_BURST, connections::REQUEST_PER_SECOND)
                })
                .allow(uptime());
            if !allowed {
                return answer(Err("too many outside requests; try again shortly".into()));
            }
            let (connection, key) = match outside_target(&hub, &applet, &job.name, &request) {
                Ok(target) => target,
                Err(error) => return answer(Err(error)),
            };
            if request.stream {
                let outside = Outside {
                    applet,
                    connection,
                    key,
                    request,
                };
                return start_stream(app, &hub, job, id.clone(), outside);
            }
            return side_call(
                app,
                &hub.outside_calls,
                job,
                id.clone(),
                applet,
                move |applet| {
                    // Counted once it has a slot, as it is sent.
                    applet
                        .meter
                        .admit(&connection.name, connection.caps, &DeviceClock)?;
                    let (answer, tokens) =
                        connections::send_counted(&Https, &connection, &key, &request)?;
                    count_tokens(applet, &connection.name, tokens);
                    Ok(answer)
                },
            );
        }
        Call::ConnectionsCancel { stream } => Ok(Value::Bool(
            lock(&hub.streams).cancel(stream, &name, generation, &name),
        )),
        Call::ConnectionsUsage { connection } => lock(&applet.connections)
            .load()
            .and_then(|list| {
                list.into_iter()
                    .find(|c| c.name == connection)
                    .ok_or_else(|| {
                        format!("connections.usage: no connection is named {connection}")
                    })
            })
            .and_then(|c| {
                serde_json::to_value(applet.meter.usage(&c.name, c.caps, &DeviceClock))
                    .map_err(|e| e.to_string())
            }),
    };
    answer(result);
}

/// Adds an answer's tokens to today's count; a count that cannot be kept
/// is said in the log, and the answer still goes to the page.
fn count_tokens(applet: &Applet, connection: &str, tokens: Option<u64>) {
    let Some(tokens) = tokens else {
        return;
    };
    if let Err(error) = applet.meter.add_tokens(connection, tokens, &DeviceClock) {
        eprintln!("applets: an outside answer's tokens were not counted: {error}");
    }
}

/// The connection a page's outside request names, and its key.
fn outside_target(
    hub: &Hub,
    applet: &Applet,
    name: &str,
    request: &OutsideRequest,
) -> Reply<(Connection, Key)> {
    let list = lock(&applet.connections).load()?;
    let connection = list
        .into_iter()
        .find(|c| c.name == request.connection)
        .ok_or_else(|| {
            format!(
                "connections.request: no connection is named {}",
                request.connection
            )
        })?;
    let key = hub.keys.get(name, &connection.name)?.ok_or_else(|| {
        format!(
            "connections.request: the key of {} is missing; set it again in Settings",
            connection.name
        )
    })?;
    Ok((connection, key))
}

/// A streamed outside request: the applet that asks, the connection it
/// goes under, its key and the request.
struct Outside {
    applet: Arc<Applet>,
    connection: Connection,
    key: Key,
    request: OutsideRequest,
}

/// Opens a streamed outside request on its own thread: the call settles
/// with `{status, headers, streamId}` once the head is read, then each part
/// goes to the same document as an `applet-stream` event.
fn start_stream(app: &AppHandle, hub: &Arc<Hub>, job: DoorJob, id: CallId, outside: Outside) {
    let Outside {
        applet,
        connection,
        key,
        request,
    } = outside;
    let started = lock(&hub.streams).start(&job.name, job.generation, &job.name);
    let (stream, cancelled) = match started {
        Ok(started) => started,
        Err(error) => {
            let script = calls::settle_script(&id, &Err(error));
            door::reply(app, job.name, job.generation, script);
            return;
        }
    };
    let (thread_app, thread_hub) = (app.clone(), hub.clone());
    let (generation, name) = (job.generation, job.name.clone());
    let thread_id = id.clone();
    let spawned = std::thread::Builder::new()
        .name("zephium-applet-stream".into())
        .spawn(move || {
            let send = |script: String| {
                door::reply(&thread_app, name.clone(), generation, script);
            };
            // Counted once it has a stream, as it is sent.
            if let Err(error) = applet
                .meter
                .admit(&connection.name, connection.caps, &DeviceClock)
            {
                lock(&thread_hub.streams).end(stream);
                send(calls::settle_script(&thread_id, &Err(error)));
                return;
            }
            // The closer is kept once the socket is connected, so a cancel
            // also ends the TLS handshake, the upload and the wait for the
            // answer's head.
            let opened = connections::open(&Https, &connection, &key, &request, &mut |closer| {
                lock(&thread_hub.streams).connected(stream, closer);
            });
            match opened {
                Err(error) => {
                    lock(&thread_hub.streams).end(stream);
                    let error = if cancelled.load(Ordering::Acquire) {
                        connections::CANCELLED.to_owned()
                    } else {
                        error
                    };
                    send(calls::settle_script(&thread_id, &Err(error)));
                }
                Ok(mut open) => {
                    let head = connections::stream_head_json(&open, stream);
                    send(calls::settle_script(&thread_id, &Ok(head)));
                    // The parts pass on unchanged; their usage is read.
                    let mut metered = Metered {
                        parts: open.parts.as_mut(),
                        scan: UsageScan::default(),
                    };
                    connections::pump(
                        &mut metered,
                        stream,
                        request.binary,
                        &cancelled,
                        connections::EVENT_GAP,
                        &mut |detail| send(calls::stream_event_script(&detail)),
                    );
                    lock(&thread_hub.streams).end(stream);
                    count_tokens(&applet, &connection.name, metered.scan.finish());
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("applets: stream thread not started: {error}");
        lock(&hub.streams).end(stream);
        let script = calls::settle_script(&id, &Err("the stream could not start".into()));
        door::reply(app, job.name, job.generation, script);
    }
}

/// The view of `name` shows document `generation` now, or went (`None`):
/// streams of its older documents end.
pub(super) fn streams_document(app: &AppHandle, name: &str, generation: Option<u64>) {
    if let Some(hub) = hub(app) {
        lock(&hub.streams).document(name, generation);
    }
}

/// Runs a slow call on its own thread, a few at a time.
fn side_call(
    app: &AppHandle,
    slots: &Arc<Slots>,
    job: DoorJob,
    id: CallId,
    applet: Arc<Applet>,
    work: impl FnOnce(&Applet) -> Result<Value, String> + Send + 'static,
) {
    let Some(slot) = slots.take() else {
        let script = calls::settle_script(
            &id,
            &Err("too many requests are running; try again shortly".into()),
        );
        door::reply(app, job.name, job.generation, script);
        return;
    };
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("zephium-applet-call".into())
        .spawn(move || {
            let _slot = slot;
            let result = work(&applet);
            let script = calls::settle_script(&id, &result);
            door::reply(&app, job.name, job.generation, script);
        });
    if let Err(error) = spawned {
        eprintln!("applets: call thread not started: {error}");
    }
}

/// The view of `name` now shows its applet's page, or no page (`false`).
/// A page that starts fetches a newer copy and syncs once.
pub(super) fn view_shows(app: &AppHandle, name: &str, shows: bool) {
    let Some(hub) = hub(app) else {
        return;
    };
    let started = {
        let mut shown = lock(&hub.shown);
        if shows {
            shown.insert(name.to_owned())
        } else {
            shown.remove(name);
            false
        }
    };
    if started && hub.registry.get(name).is_some() {
        refresh_copy(&hub, name);
        hub.trigger(Job::Round(name.to_owned(), None));
    }
}

/// Fetches the applet's files in the background when the server has a new
/// version; the next start of the applet uses them (`Copy::start`), and
/// entries the server refused go again, since it may read them now. Once at
/// a time.
fn refresh_copy(hub: &Arc<Hub>, name: &str) {
    if !lock(&hub.fetching).insert(name.to_owned()) {
        return;
    }
    let hub = hub.clone();
    let name = name.to_owned();
    let spawned = std::thread::Builder::new()
        .name("zephium-applet-files".into())
        .spawn(move || {
            if let Ok(applet) = hub.applet(&name) {
                let link = lock(&applet.link).clone();
                match applet.copy.update(&link, &Https) {
                    Ok(Updated::New(_) | Updated::Next(_)) => hub.retry_refused(&applet),
                    Ok(Updated::Same(_)) => {}
                    Err(error) => {
                        eprintln!("applets: the applet {name} was not updated: {error}");
                    }
                }
            }
            lock(&hub.fetching).remove(&name);
        });
    if let Err(error) = spawned {
        eprintln!("applets: files thread not started: {error}");
    }
}

fn response(status: u16, media_type: &str, bytes: Vec<u8>) -> HttpResponse<Cow<'static, [u8]>> {
    HttpResponse::builder()
        .status(status)
        .header("Content-Type", media_type)
        .header("Cache-Control", "no-cache")
        .header("X-Content-Type-Options", "nosniff")
        .body(Cow::Owned(bytes))
        .unwrap_or_else(|_| HttpResponse::new(Cow::Borrowed(&[][..])))
}

/// The `applet:` scheme of applet `name`'s view: that applet's own files
/// from its kept copy, only while the view shows it or is opening it
/// (`door::serves`), and never another applet's. With no copy yet, the first
/// request fetches one (once at a time); with no network either, the entry
/// page says so in plain words.
pub(super) fn scheme_handler(
    app: AppHandle,
    name: String,
) -> impl Fn(wry::WebViewId<'_>, HttpRequest<Vec<u8>>, RequestAsyncResponder) + Send + Sync + 'static
{
    move |_, request, responder| {
        let app = app.clone();
        let uri = request.uri().to_string();
        let path = request.uri().path().to_owned();
        // WebKit starts scheme tasks on the main thread, where the view's
        // state lives; anywhere else the request is refused.
        let serves = objc2::MainThreadMarker::new().is_some()
            && bridge::applet_name_of(&uri)
                .is_some_and(|asked| asked == name && door::serves(&name));
        if !serves {
            responder.respond(response(404, "text/plain", b"not found".to_vec()));
            return;
        }
        let method = request.method().as_str().to_owned();
        let spawned = std::thread::Builder::new()
            .name("zephium-applet-file".into())
            .spawn(move || responder.respond(serve(&app, &uri, &path, &method)));
        if let Err(error) = spawned {
            eprintln!("applets: file thread not started: {error}");
        }
    }
}

fn serve(app: &AppHandle, uri: &str, path: &str, method: &str) -> HttpResponse<Cow<'static, [u8]>> {
    let Some(name) = bridge::applet_name_of(uri) else {
        return response(404, "text/plain", b"not found".to_vec());
    };
    if method != "GET" && method != "HEAD" {
        return response(405, "text/plain", b"GET only".to_vec());
    }
    let Some(hub) = hub(app) else {
        return response(503, "text/plain", b"not ready".to_vec());
    };
    let applet = match hub.applet(&name) {
        Ok(applet) => applet,
        Err(error) => {
            return response(
                404,
                "text/html; charset=utf-8",
                offline_page(&name, &error).into_bytes(),
            )
        }
    };
    let entry = matches!(path, "" | "/" | "/index.html");
    if entry {
        // The applet starts: a version fetched while it was open goes in place.
        if let Err(error) = applet.copy.start() {
            eprintln!("applets: the applet {name}'s new version waits: {error}");
        }
    }
    if let Some(served) = applet.copy.serve(path) {
        return response(200, &served.media_type, served.bytes);
    }
    if !entry || applet.copy.current().is_some() {
        return response(404, "text/plain", b"not found".to_vec());
    }
    // The first start: fetch the copy now, once at a time.
    let why = if lock(&hub.fetching).insert(name.clone()) {
        let link = lock(&applet.link).clone();
        let result = applet.copy.update(&link, &Https);
        lock(&hub.fetching).remove(&name);
        match result {
            Ok(_) => match applet.copy.serve(path) {
                Some(served) => return response(200, &served.media_type, served.bytes),
                None => "the fetched copy has no start page".to_owned(),
            },
            Err(error) => error.to_string(),
        }
    } else {
        "it is being fetched now; reload in a moment".to_owned()
    };
    response(
        200,
        "text/html; charset=utf-8",
        offline_page(&name, &why).into_bytes(),
    )
}

/// Whether applet `view`'s view may navigate to `url`: only its own
/// applet's pages, by the shared rule. A main-frame navigation admitted lets
/// the view fetch the applet's files.
pub(super) fn admits(
    app: &AppHandle,
    view: &str,
    url: &str,
    action: &wry::AppleNavigationAction,
) -> bool {
    let Some(hub) = hub(app) else {
        return false;
    };
    if bridge::applet_name_of(url).as_deref() != Some(view) {
        return false;
    }
    let kind = match action.navigation_type {
        wry::AppleNavigationType::BackForward | wry::AppleNavigationType::Reload => {
            bridge::NavKind::History
        }
        _ => bridge::NavKind::Page,
    };
    let source = action
        .source
        .as_ref()
        .map(|s| (s.scheme.as_str(), s.host.as_str(), s.is_main_frame));
    let admitted = bridge::admits_navigation(
        url,
        |name| hub.registry.get(name).is_some(),
        action.target_is_main_frame,
        kind,
        source,
        door::is_expected(view, url),
    );
    if admitted && action.target_is_main_frame == Some(true) {
        door::admitted(view, url);
    }
    admitted
}

/// The server origin applet `name` is paired with, if it is paired.
pub(super) fn origin(app: &AppHandle, name: &str) -> Option<String> {
    hub(app)?
        .registry
        .get(name)
        .map(|paired| paired.link.base.origin())
}

/// Whether applet `name` is paired here.
pub(super) fn is_paired(app: &AppHandle, name: &str) -> bool {
    hub(app).is_some_and(|hub| hub.registry.get(name).is_some())
}

/// Clears the pairing dialog's flag however its task ends.
struct AskingGuard(Arc<Hub>);

impl Drop for AskingGuard {
    fn drop(&mut self) {
        self.0.asking.store(false, Ordering::Release);
    }
}

/// A link pasted in Settings: checked, then the native confirm dialog on the
/// main window; kept only once the person says yes. One dialog at a time.
pub(super) async fn pair_pasted(caller: &WebviewWindow, text: &str) -> AppletPairing {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let refused = |message: String| AppletPairing::Refused { message };
    let app = caller.app_handle().clone();
    let Some(hub) = hub(&app) else {
        return refused("the applet host is not ready".into());
    };
    let link = match AppletLink::parse(text) {
        Ok(link) => link,
        Err(error) => return refused(link::refused_message(&error)),
    };
    if hub.asking.swap(true, Ordering::AcqRel) {
        return refused("a pairing question is open already".into());
    }
    let _asking = AskingGuard(hub.clone());
    let before = hub.registry.get(&link.name).map(|paired| paired.link);
    let moves = link::moves_server(&link, before.as_ref());
    let (tx, rx) = mpsc::channel();
    app.dialog()
        .message(link::confirm_message(&link, before.as_ref()))
        .title(link::confirm_title(&link))
        .kind(if moves {
            MessageDialogKind::Warning
        } else {
            MessageDialogKind::Info
        })
        .parent(caller)
        .buttons(MessageDialogButtons::OkCancelCustom(
            link::CONFIRM_BUTTON.into(),
            link::CANCEL_BUTTON.into(),
        ))
        .show(move |confirmed| {
            let _ = tx.send(confirmed);
        });
    // The person may take their time: the wait sits off the async runtime.
    let confirmed = tauri::async_runtime::spawn_blocking(move || rx.recv().unwrap_or(false))
        .await
        .unwrap_or(false);
    if !confirmed {
        return AppletPairing::Cancelled;
    }
    if moves {
        // The old server's page goes now; the new one loads in a view of
        // its own, with storage of its own.
        super::view::forget(&app, &link.name).await;
    }
    let old_origin = before
        .as_ref()
        .filter(|_| moves)
        .map(|old| old.base.origin());
    let pair_app = app.clone();
    let paired =
        tauri::async_runtime::spawn_blocking(move || pair(&pair_app, &link).map(|()| link))
            .await
            .unwrap_or_else(|_| Err(rules::FAILED.into()));
    match paired {
        Ok(link) => {
            if let Some(old) = old_origin {
                super::view::drop_store(&app, &link.name, &old);
            }
            AppletPairing::Paired {
                message: link::paired_notice(&link),
            }
        }
        Err(message) => refused(message),
    }
}

/// Keeps a confirmed pairing. A new device id for an applet already here
/// takes over its unsent notes; nothing local is dropped.
fn pair(app: &AppHandle, link: &AppletLink) -> Reply<()> {
    let hub = hub(app).ok_or("the applet host is not ready")?;
    let kept = hub.registry.get(&link.name).map(|paired| paired.link);
    if link::moves_server(link, kept.as_ref()) {
        // The new server's page must not use keys given to the old one's:
        // they go before the link changes, and if they cannot all go the
        // pairing stops here, the old server kept.
        let applet = hub.applet(&link.name)?;
        lock(&applet.connections)
            .clear(&link.name, hub.keys.as_ref())
            .map_err(|error| format!("{}: {error}", link::KEYS_NOT_REMOVED))?;
        lock(&hub.streams).cancel_applet(&link.name);
    }
    let before = hub
        .applets
        .pair(link, SystemClock.now_ms())
        .map_err(|e| e.to_string())?;
    let applet = hub.applet(&link.name)?;
    *lock(&applet.link) = link.clone();
    let device_changed = before.is_some_and(|b| b.link.device != link.device);
    if device_changed {
        lock(&applet.store)
            .repair(&link.device)
            .map_err(|e| e.to_string())?;
    }
    refresh_copy(&hub, &link.name);
    hub.trigger(Job::Round(link.name.clone(), None));
    Ok(())
}

pub(super) fn list(app: &AppHandle) -> Vec<AppletSummary> {
    let Some(hub) = hub(app) else {
        return Vec::new();
    };
    let saved = super::stage::Saved::read(&hub.folder);
    let resume = saved.resume(|name| hub.registry.get(name).is_some());
    hub.list()
        .into_iter()
        .map(summary)
        .map(|mut applet| {
            applet.resume = resume == Some(applet.name.as_str());
            if applet.resume {
                applet.beside = saved.beside(&applet.name).map(|(right, _)| right);
            }
            applet
        })
        .collect()
}

/// The applet folder, where the stage is kept.
pub(super) fn folder(app: &AppHandle) -> Option<std::path::PathBuf> {
    hub(app).map(|hub| hub.folder.clone())
}

pub(super) async fn sync_now(app: &AppHandle, name: String) -> AppletSynced {
    let refused = |message: String| AppletSynced::Refused { message };
    let Some(hub) = hub(app) else {
        return refused("the applet host is not ready".into());
    };
    let (tx, rx) = mpsc::channel();
    let ready = {
        let hub = hub.clone();
        let name = name.clone();
        tauri::async_runtime::spawn_blocking(move || -> Reply<()> {
            hub.registry.get(&name).ok_or("this applet is not added")?;
            if let Ok(applet) = hub.applet(&name) {
                hub.retry_refused(&applet);
            }
            // A copy that could not be fetched at pairing is fetched now.
            refresh_copy(&hub, &name);
            Ok(())
        })
        .await
        .unwrap_or_else(|_| Err(rules::FAILED.into()))
    };
    if let Err(message) = ready {
        return refused(message);
    }
    hub.trigger(Job::Round(
        name.clone(),
        Some(Box::new(move |_, _| {
            let _ = tx.send(());
        })),
    ));
    let info = tauri::async_runtime::spawn_blocking(move || {
        let _ = rx.recv_timeout(SYNC_NOW_WAIT);
        hub.info(&name)
    })
    .await
    .ok()
    .flatten();
    match info {
        Some(info) => AppletSynced::Synced {
            applet: summary(info),
        },
        None => refused("this applet is not added".into()),
    }
}

/// Removes applet `name`: its view goes first, then its files and the keys
/// of its outside connections.
pub(super) async fn remove(app: &AppHandle, name: String) -> AppletDone {
    let Some(hub) = hub(app) else {
        return AppletDone::Refused {
            message: "the applet host is not ready".into(),
        };
    };
    let origin = origin(app, &name);
    super::view::forget(app, &name).await;
    let store_name = name.clone();
    let removed = tauri::async_runtime::spawn_blocking(move || {
        lock(&hub.streams).cancel_applet(&name);
        lock(&hub.shown).remove(&name);
        let removed = hub.applets.remove(&name).map_err(|e| e.to_string());
        if removed.is_ok() {
            // By account, not by the kept list, so a damaged list leaves no
            // key; one left anyway goes at the next launch.
            if let Err(error) = connections::delete_applet_keys(&name, hub.keys.as_ref()) {
                eprintln!("applets: a connection key of {name} was not removed: {error}");
            }
        }
        removed
    })
    .await
    .unwrap_or_else(|_| Err(rules::FAILED.into()));
    match removed {
        Ok(()) => {
            if let Some(origin) = origin {
                super::view::drop_store(app, &store_name, &origin);
            }
            AppletDone::Done
        }
        Err(message) => AppletDone::Refused { message },
    }
}

pub(super) fn connections_list(app: &AppHandle, name: &str) -> Reply<Vec<AppletConnection>> {
    let hub = hub(app).ok_or("the applet host is not ready")?;
    hub.registry.get(name).ok_or("this applet is not added")?;
    let applet = hub.applet(name)?;
    let list = lock(&applet.connections).load()?;
    Ok(connection_views(&applet, &list))
}

pub(super) fn connection_save(
    app: &AppHandle,
    applet: &str,
    name: &str,
    base: &str,
    key: Option<&str>,
    (tokens, requests): (Option<u64>, Option<u64>),
) -> Reply<Vec<AppletConnection>> {
    let hub = hub(app).ok_or("the applet host is not ready")?;
    hub.registry.get(applet).ok_or("this applet is not added")?;
    let opened = hub.applet(applet)?;
    let caps = CapsChange { tokens, requests };
    let list = lock(&opened.connections).save_one_with_caps(
        applet,
        hub.keys.as_ref(),
        name,
        base,
        key,
        caps,
    )?;
    Ok(connection_views(&opened, &list))
}

pub(super) fn connection_remove(
    app: &AppHandle,
    applet: &str,
    name: &str,
) -> Reply<Vec<AppletConnection>> {
    let hub = hub(app).ok_or("the applet host is not ready")?;
    hub.registry.get(applet).ok_or("this applet is not added")?;
    let opened = hub.applet(applet)?;
    let list = lock(&opened.connections).remove_one(applet, hub.keys.as_ref(), name)?;
    Ok(connection_views(&opened, &list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_too_large_for_the_frame_read_as_the_largest() {
        let info = AppletInfo {
            name: "lara".into(),
            server: "lara.tail.ts.net".into(),
            last_sync_at: Some(1_700_000_000_000),
            last_error: None,
            pending_entries: u64::from(u32::MAX) + 5,
            pending_blobs: 3,
            syncing: false,
            ready: true,
        };
        let view = summary(info);
        assert_eq!(view.pending_entries, u32::MAX);
        assert_eq!(view.pending_blobs, 3);
        assert_eq!(view.last_sync_at, Some(1_700_000_000_000));
    }

    #[test]
    fn the_desktop_bounds_match_the_shared_crate() {
        assert_eq!(rules::MAX_LINK_BYTES, link::MAX_LINK_BYTES);
        assert_eq!(rules::MAX_NAME_BYTES, link::MAX_NAME_CHARS);
        assert_eq!(rules::MAX_BASE_BYTES, connections::MAX_BASE_BYTES);
        assert_eq!(rules::MAX_KEY_BYTES, connections::MAX_KEY_BYTES);
        assert!(rules::picker_belongs(bridge::APPLET_SCHEME, "lara", "lara"));
        assert_eq!(rules::MAX_TOKEN_CAP, connections::usage::MAX_TOKEN_CAP);
        assert_eq!(rules::MAX_REQUEST_CAP, connections::usage::MAX_REQUEST_CAP);
        for name in ["lara", "a-1", "Lara", "-x", "", "lära"] {
            assert_eq!(
                rules::check_name(name).is_ok(),
                link::is_applet_name(name),
                "{name}"
            );
        }
    }

    #[test]
    fn settings_sees_the_caps_and_todays_use_never_a_key() {
        let info = ConnectionInfo {
            name: "openai".into(),
            base: "https://api.openai.com/v1".into(),
            token_cap: 2_000_000,
            request_cap: 0,
            usage: Some(connections::usage::Usage {
                tokens_today: 1_234,
                requests_today: 5,
                token_cap: 2_000_000,
                request_cap: 0,
                resets_at: 1_700_000_000_000,
            }),
        };
        let view = connection_view(info.clone());
        assert_eq!((view.token_cap, view.request_cap), (2_000_000, 0));
        let usage = view.usage.unwrap();
        assert_eq!((usage.tokens_today, usage.requests_today), (1_234, 5));
        assert_eq!(usage.resets_at, 1_700_000_000_000);
        let text = serde_json::to_string(&connection_view(info)).unwrap();
        assert!(!text.contains("key"), "{text}");
        let unread = connection_view(ConnectionInfo {
            usage: None,
            ..ConnectionInfo::from(&Connection {
                name: "x".into(),
                base: connections::OutsideBase::parse("https://api.example.com/v1").unwrap(),
                caps: Default::default(),
            })
        });
        assert_eq!(unread.usage, None);
    }

    #[test]
    fn the_rate_clock_only_goes_forward() {
        let first = uptime();
        let second = uptime();
        assert!(second >= first && first >= 0.0);
    }
}
