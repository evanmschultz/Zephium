//! The applet bridge end to end: pair, fetch the applet, write entries and a
//! blob, push, pull them on a second device, start offline, be refused then
//! accepted, and lose a push's answer, all without losing a note. Each
//! scenario runs against the in-process [`FakeServer`]; the same scenario
//! runs against a real lara-server on loopback when one is given (see
//! [`against_a_real_lara_server`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde_json::json;

use super::copy::{Copy, Updated};
use super::fake_server::FakeServer;
use super::link::AppletLink;
use super::net::{Limits, NetError, Request, Response, Transport};
use super::registry::Registry;
use super::store::Store;
use super::sync::{self, SyncError};
use super::{Clock, SystemClock};

struct Fixed(u64);

impl Clock for Fixed {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

/// Loses the answer to the next push after the server got it, as a cut
/// connection or a killed app does.
struct LoseNextPushAnswer<'a> {
    inner: &'a dyn Transport,
    armed: AtomicBool,
}

impl Transport for LoseNextPushAnswer<'_> {
    fn send(
        &self,
        base: &super::link::Base,
        request: &Request,
        limits: Limits,
    ) -> Result<Response, NetError> {
        let response = self.inner.send(base, request, limits)?;
        if request.target == "/sync/push" && self.armed.swap(false, Ordering::SeqCst) {
            return Err(NetError::Broken);
        }
        Ok(response)
    }
}

/// Spoils the signature of the next request, so the server refuses it.
struct SpoilNextSignature<'a> {
    inner: &'a dyn Transport,
    armed: AtomicBool,
}

impl Transport for SpoilNextSignature<'_> {
    fn send(
        &self,
        base: &super::link::Base,
        request: &Request,
        limits: Limits,
    ) -> Result<Response, NetError> {
        let mut request = request.clone();
        if self.armed.swap(false, Ordering::SeqCst) {
            for (name, value) in &mut request.headers {
                if name == "x-zs-sig" {
                    *value = "AAAA".into();
                }
            }
        }
        self.inner.send(base, &request, limits)
    }
}

fn device(dir: &std::path::Path, link: &AppletLink) -> Mutex<Store> {
    let registry = Registry::new(dir);
    registry.pair(link, 1).unwrap();
    Mutex::new(Store::open(&registry.paths(&link.name).unwrap()).unwrap())
}

fn pending(store: &Mutex<Store>) -> u64 {
    store.lock().unwrap().status().unwrap().pending_entries
}

/// The whole story, on any server that holds `a` and `b` as devices.
fn the_whole_story(transport: &dyn Transport, clock: &dyn Clock, a: &AppletLink, b: &AppletLink) {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();

    // Pair and fetch the applet.
    let store_a = device(dir_a.path(), a);
    let copy_a = Copy::new(
        &Registry::new(dir_a.path()).paths(&a.name).unwrap().copy(),
        &a.name,
    );
    assert!(matches!(
        copy_a.update(a, transport).unwrap(),
        Updated::New(_)
    ));
    let page = copy_a.serve("/").expect("the entry page is kept");
    assert!(page.media_type.starts_with("text/html"));

    // Write entries and a blob; push.
    let picture = format!("\u{89}PNG fake picture bytes {}", super::wire::new_uuid()).into_bytes();
    let hash = store_a.lock().unwrap().put_blob(&picture).unwrap();
    let mut ids = Vec::new();
    for n in 0..3 {
        let payload = json!({"v": 1, "page": "p1", "text": format!("note {n}"), "blob": hash});
        let kept = store_a
            .lock()
            .unwrap()
            .append(&a.device, clock.now_ms(), "zephium.e2e", &payload, None)
            .unwrap();
        ids.push(kept.id);
    }
    assert_eq!(pending(&store_a), 3);
    let report = sync::round(&store_a, a, transport, clock).unwrap();
    assert_eq!((report.pushed, report.blobs_sent), (3, 1));
    assert_eq!(pending(&store_a), 0);
    assert_eq!(store_a.lock().unwrap().status().unwrap().pending_blobs, 0);

    // A second device pulls them, and the blob.
    let store_b = device(dir_b.path(), b);
    let report = sync::round(&store_b, b, transport, clock).unwrap();
    assert!(report.pulled >= 3, "{report:?}");
    let page = store_b.lock().unwrap().since(0, 500, usize::MAX).unwrap();
    for id in &ids {
        let got = page
            .entries
            .iter()
            .find(|e| &e.entry.id == id)
            .expect("pulled");
        assert!(!got.mine && got.sent);
        assert_eq!(got.entry.device, a.device);
    }
    assert!(!store_b.lock().unwrap().status().unwrap().cursor.is_empty());
    assert_eq!(store_b.lock().unwrap().get_blob(&hash).unwrap(), None);
    let fetched = sync::fetch_blob(&store_b, b, transport, clock, &hash).unwrap();
    assert_eq!(fetched.as_deref(), Some(picture.as_slice()));
    assert_eq!(
        store_b.lock().unwrap().get_blob(&hash).unwrap().as_deref(),
        Some(picture.as_slice())
    );

    // B writes back; A pulls it.
    let reply = store_b
        .lock()
        .unwrap()
        .append(
            &b.device,
            clock.now_ms(),
            "zephium.e2e",
            &json!({"v": 1, "text": "from b"}),
            None,
        )
        .unwrap();
    sync::round(&store_b, b, transport, clock).unwrap();
    sync::round(&store_a, a, transport, clock).unwrap();
    let page = store_a.lock().unwrap().since(0, 500, usize::MAX).unwrap();
    assert!(page.entries.iter().any(|e| e.entry.id == reply.id));
    // A's own entries did not come back twice.
    for id in &ids {
        assert_eq!(page.entries.iter().filter(|e| &e.entry.id == id).count(), 1);
    }

    // An unsigned 401 sends nothing; the next round does.
    let n = store_a
        .lock()
        .unwrap()
        .append(
            &a.device,
            clock.now_ms(),
            "zephium.e2e",
            &json!({"after": "401"}),
            None,
        )
        .unwrap();
    let spoil = SpoilNextSignature {
        inner: transport,
        armed: AtomicBool::new(true),
    };
    assert_eq!(
        sync::round(&store_a, a, &spoil, clock).unwrap_err(),
        SyncError::NotAccepted
    );
    assert_eq!(pending(&store_a), 1);
    sync::round(&store_a, a, &spoil, clock).unwrap();
    assert_eq!(pending(&store_a), 0);

    // The answer to a push is lost after the server kept it, and the app is
    // killed: nothing is lost, and the next round settles it once.
    let m = store_a
        .lock()
        .unwrap()
        .append(
            &a.device,
            clock.now_ms(),
            "zephium.e2e",
            &json!({"after": "cut"}),
            None,
        )
        .unwrap();
    let lose = LoseNextPushAnswer {
        inner: transport,
        armed: AtomicBool::new(true),
    };
    assert!(matches!(
        sync::round(&store_a, a, &lose, clock),
        Err(SyncError::Net(_))
    ));
    assert_eq!(pending(&store_a), 1);
    drop(store_a);
    let store_a =
        Mutex::new(Store::open(&Registry::new(dir_a.path()).paths(&a.name).unwrap()).unwrap());
    assert_eq!(pending(&store_a), 1);
    sync::round(&store_a, a, transport, clock).unwrap();
    assert_eq!(pending(&store_a), 0);
    sync::round(&store_b, b, transport, clock).unwrap();
    let page = store_b.lock().unwrap().since(0, 500, usize::MAX).unwrap();
    for id in [&n.id, &m.id] {
        assert_eq!(
            page.entries.iter().filter(|e| &e.entry.id == id).count(),
            1,
            "{id}"
        );
    }

    // Offline: the copy still serves, writes still keep, the round says why.
    let offline = Offline;
    assert_eq!(
        copy_a.serve("/").unwrap().bytes,
        copy_a.serve("/index.html").unwrap().bytes
    );
    store_a
        .lock()
        .unwrap()
        .append(
            &a.device,
            clock.now_ms(),
            "zephium.e2e",
            &json!({"offline": true}),
            None,
        )
        .unwrap();
    let (result, status) = sync::round_and_record(&store_a, a, &offline, clock);
    assert!(result.is_err());
    assert_eq!(status.pending_entries, 1);
    assert!(status.last_error.unwrap().contains("Tailscale"));
    let (result, status) = sync::round_and_record(&store_a, a, transport, clock);
    result.unwrap();
    assert_eq!((status.pending_entries, status.last_error), (0, None));
}

struct Offline;

impl Transport for Offline {
    fn send(&self, _: &super::link::Base, _: &Request, _: Limits) -> Result<Response, NetError> {
        Err(NetError::Unreachable)
    }
}

fn second_device() -> AppletLink {
    let mut b = super::link::tests::sample();
    b.device = "EBESExQVFhcYGRobHB0eHw".into();
    b.secret = super::link::Secret::from_bytes([9; 32]);
    b
}

#[test]
fn the_whole_story_against_the_fake_server() {
    let server = FakeServer::new();
    server.set_applet(&[
        ("index.html", b"<!doctype html><p>Lara</p>"),
        ("assets/app.js", b"console.log(1)"),
    ]);
    let a = super::link::tests::sample();
    let b = second_device();
    server.add_device(&b);
    let clock = Fixed(u64::try_from(server.now_s()).unwrap() * 1000);
    the_whole_story(&server, &clock, &a, &b);
    // The server holds each entry once.
    let log = server.log();
    let mut ids: Vec<_> = log.iter().map(|e| e.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), log.len());
    assert!(server
        .seen()
        .iter()
        .all(|s| s.contains("https://mac.tail1.ts.net/")));
}

#[test]
fn a_first_start_offline_has_no_copy_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let copy = Copy::new(dir.path(), "lara");
    assert!(copy
        .update(&super::link::tests::sample(), &Offline)
        .is_err());
    assert!(copy.serve("/").is_none());
    let page = super::copy::offline_page("lara", &NetError::Unreachable.to_string());
    assert!(page.contains("Tailscale"));
}

#[test]
fn a_revoked_device_is_not_accepted_and_keeps_its_notes() {
    let server = FakeServer::new();
    let a = super::link::tests::sample();
    let clock = Fixed(u64::try_from(server.now_s()).unwrap() * 1000);
    let dir = tempfile::tempdir().unwrap();
    let store = device(dir.path(), &a);
    store
        .lock()
        .unwrap()
        .append(&a.device, 1, "zephium.e2e", &json!(1), None)
        .unwrap();
    server.revoke(&a.device);
    let (result, status) = sync::round_and_record(&store, &a, &server, &clock);
    assert_eq!(result.unwrap_err(), SyncError::NotAccepted);
    assert_eq!(status.pending_entries, 1);
    assert!(status.last_error.unwrap().contains("did not accept"));
    // A clock off by more than two minutes is refused the same way.
    server.add_device(&a);
    let late = Fixed(clock.0 + 200_000);
    assert_eq!(
        sync::round(&store, &a, &server, &late).unwrap_err(),
        SyncError::NotAccepted
    );
    sync::round(&store, &a, &server, &clock).unwrap();
    assert_eq!(pending(&store), 0);
}

#[test]
fn many_entries_go_in_batches_and_pulls_page() {
    let server = FakeServer::new();
    let a = super::link::tests::sample();
    let b = second_device();
    server.add_device(&b);
    let clock = Fixed(u64::try_from(server.now_s()).unwrap() * 1000);
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let store_a = device(dir_a.path(), &a);
    for n in 0..1203 {
        store_a
            .lock()
            .unwrap()
            .append(&a.device, n, "stroke.add", &json!({"n": n}), None)
            .unwrap();
    }
    let report = sync::round(&store_a, &a, &server, &clock).unwrap();
    assert_eq!(report.pushed, 1203);
    let store_b = device(dir_b.path(), &b);
    let report = sync::round(&store_b, &b, &server, &clock).unwrap();
    assert_eq!(report.pulled, 1203);
    assert_eq!(store_b.lock().unwrap().cursor(), "1.1203");
    let pushes = server
        .seen()
        .iter()
        .filter(|s| s.ends_with("/sync/push"))
        .count();
    assert_eq!(pushes, 3);
}

#[test]
fn an_entry_the_server_refuses_is_kept_and_does_not_block_the_rest() {
    let server = FakeServer::new();
    let a = super::link::tests::sample();
    let clock = Fixed(u64::try_from(server.now_s()).unwrap() * 1000);
    let dir = tempfile::tempdir().unwrap();
    let store = device(dir.path(), &a);
    let append = |kind: &str, payload: serde_json::Value| {
        store
            .lock()
            .unwrap()
            .append(&a.device, 1, kind, &payload, None)
            .unwrap()
            .id
    };
    let first = append("note.text", json!({"region": "r1", "text": "ok"}));
    let bad = append("note.text", json!({"text": "no region"}));
    let last = append("note.text", json!({"region": "r1", "text": "after"}));
    let (result, status) = sync::round_and_record(&store, &a, &server, &clock);
    match result.unwrap_err() {
        SyncError::EntriesRefused { count, message } => {
            assert_eq!(count, 1);
            assert!(message.contains("lacks region"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let held: Vec<String> = server.log().into_iter().map(|e| e.id).collect();
    assert_eq!(held, [first, last]);
    // The refused entry is kept, still readable, still pending, and set aside.
    assert_eq!((status.pending_entries, status.refused_entries), (1, 1));
    let page = store.lock().unwrap().since(0, 10, usize::MAX).unwrap();
    assert!(page.entries.iter().any(|e| e.entry.id == bad && !e.sent));
    let (result, status) = sync::round_and_record(&store, &a, &server, &clock);
    result.unwrap();
    assert_eq!(status.refused_entries, 1);
    // A sync the person asks for, or a new applet version, gives it another
    // chance: the server is asked again, and refuses it again here.
    assert_eq!(store.lock().unwrap().retry_refused().unwrap(), 1);
    let (result, status) = sync::round_and_record(&store, &a, &server, &clock);
    assert!(matches!(
        result.unwrap_err(),
        SyncError::EntriesRefused { count: 1, .. }
    ));
    assert_eq!((status.pending_entries, status.refused_entries), (1, 1));
    // A new pairing gives it another chance.
    store.lock().unwrap().repair(&a.device).unwrap();
    assert_eq!(store.lock().unwrap().status().unwrap().refused_entries, 0);
}

#[test]
fn entries_left_by_an_unfinished_re_pair_still_send() {
    // The registry took the new device, then the app ended before the store
    // took over the old device's entries: more than one batch of them.
    let server = FakeServer::new();
    let a = super::link::tests::sample();
    let clock = Fixed(u64::try_from(server.now_s()).unwrap() * 1000);
    let dir = tempfile::tempdir().unwrap();
    let store = device(dir.path(), &a);
    let old = "MDEyMzQ1Njc4OWFiY2RlZg";
    for n in 0..(super::wire::MAX_PUSH_ENTRIES + 3) {
        store
            .lock()
            .unwrap()
            .append(old, 1, "stroke.add", &json!({"n": n}), None)
            .unwrap();
    }
    let last = store
        .lock()
        .unwrap()
        .append(&a.device, 1, "stroke.add", &json!({"n": "new"}), None)
        .unwrap();
    let report = sync::round(&store, &a, &server, &clock).unwrap();
    assert_eq!(report.pushed, super::wire::MAX_PUSH_ENTRIES + 4);
    assert_eq!(pending(&store), 0);
    let log = server.log();
    assert!(log.iter().all(|e| e.device == a.device));
    assert!(log.iter().any(|e| e.id == last.id));
}

#[test]
fn a_pull_after_the_server_log_was_replaced_starts_over() {
    let server = FakeServer::new();
    let a = super::link::tests::sample();
    let b = second_device();
    server.add_device(&b);
    let clock = Fixed(u64::try_from(server.now_s()).unwrap() * 1000);
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let store_a = device(dir_a.path(), &a);
    for n in 0..3 {
        store_a
            .lock()
            .unwrap()
            .append(&a.device, 1, "zephium.e2e", &json!(n), None)
            .unwrap();
    }
    sync::round(&store_a, &a, &server, &clock).unwrap();
    let store_b = device(dir_b.path(), &b);
    assert_eq!(
        sync::round(&store_b, &b, &server, &clock).unwrap().pulled,
        3
    );
    assert_eq!(store_b.lock().unwrap().cursor(), "1.3");
    // The server's log is restored from an older copy, plus one new entry.
    let mut log = server.log();
    log.truncate(1);
    let newer = super::wire::Entry {
        id: "0f8fad5b-d9cb-469f-a165-70867728950e".into(),
        device: a.device.clone(),
        seq: 9,
        time: 1,
        kind: "zephium.e2e".into(),
        payload: json!("newer"),
    };
    log.push(newer.clone());
    server.replace_log(log);
    let report = sync::round(&store_b, &b, &server, &clock).unwrap();
    assert_eq!(report.pulled, 1);
    assert_eq!(store_b.lock().unwrap().cursor(), "1.2");
    let page = store_b.lock().unwrap().since(0, 10, usize::MAX).unwrap();
    assert_eq!(page.entries.len(), 4);
    assert!(page.entries.iter().any(|e| e.entry.id == newer.id));
}

/// The same story against a real lara-server on this machine's loopback.
/// Start one with a temporary data folder and two pairings, then run with
/// `LARA_E2E_ADDR=127.0.0.1:<port>`, `LARA_E2E_LINK_A` and
/// `LARA_E2E_LINK_B` set to the two links (see the report).
#[test]
#[ignore = "needs a running lara-server on loopback; see the doc comment"]
fn against_a_real_lara_server() {
    let addr: std::net::SocketAddr = std::env::var("LARA_E2E_ADDR").unwrap().parse().unwrap();
    let a = AppletLink::parse(&std::env::var("LARA_E2E_LINK_A").unwrap()).unwrap();
    let b = AppletLink::parse(&std::env::var("LARA_E2E_LINK_B").unwrap()).unwrap();
    let transport = super::net::Loopback(addr);
    the_whole_story(&transport, &SystemClock, &a, &b);
}
