//! The Mac's sync listener.
//!
//! [`start`] runs one supervisor thread for the life of the app. Every
//! [`RESCAN`] it reads the sidecar and the Mac's tailnet addresses: while a
//! device is paired and sync is on, it keeps one listener on each tailnet
//! address at [`DEFAULT_PORT`](crate::DEFAULT_PORT); otherwise none. It
//! never binds a wildcard or a LAN address. Pairing, revoking and turning
//! sync off or on from the command line take effect at the next scan;
//! [`rescan_now`] lets the app's own Settings skip the wait. A pairing left
//! unused for [`LINK_TTL_SECS`](crate::sidecar::LINK_TTL_SECS) is refused and
//! removed, and a waiting pairing links on its device's first signed request.
//!
//! Each connection carries one signed request and one signed reply. Nothing
//! is read past the head until the device and its clock check out, and a
//! panic would end the browser, so no path here unwraps.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufReader, Read};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::auth::{self, ReplayGuard};
use crate::http::{self, Head, HttpError};
use crate::hub::{self, HubError};
use crate::sidecar::{LinkState, Sidecar};
use crate::wire::{self, SyncRequest, MAX_BODY_BYTES, MAX_ID_CHARS};
use crate::{tailnet, SharedStore, DEFAULT_PORT, SIDECAR_FILE};

/// How often the supervisor re-reads the sidecar and the addresses.
pub const RESCAN: Duration = Duration::from_secs(10);
/// How long an accept wait lasts before the stop flag is checked again.
const ACCEPT_WAIT_MS: libc::c_int = 1000;
/// Connections handled at once; more are closed unanswered.
const MAX_CONNECTIONS: usize = 8;
/// Connections one peer address may hold at once, so one peer cannot take
/// every slot.
const MAX_CONNECTIONS_PER_PEER: usize = 2;
/// How long a read or write may stall.
const IO_TIMEOUT: Duration = Duration::from_secs(15);
/// How long one whole exchange may take.
const EXCHANGE_DEADLINE: Duration = Duration::from_secs(60);
/// The saved session is read from the store at most this often.
const SESSION_MIN_INTERVAL: Duration = Duration::from_secs(30);

/// Wakes the supervisor before its next [`RESCAN`].
static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Has the supervisor read the sidecar and the addresses again now, as after
/// a pairing, a removal or the sync switch in Settings.
pub fn rescan_now() {
    *lock(&WAKE.0) = true;
    WAKE.1.notify_all();
}

/// Sleeps up to `timeout`, or until [`rescan_now`].
fn wait_for_rescan(timeout: Duration) {
    let mut woken = lock(&WAKE.0);
    let deadline = Instant::now() + timeout;
    while !*woken {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        woken = WAKE
            .1
            .wait_timeout(woken, left)
            .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
    }
    *woken = false;
}

/// Starts the supervisor thread for `data_dir`, the folder that holds the
/// store and `sync.sqlite`. Returns at once; the thread runs until exit.
pub fn start(store: SharedStore, data_dir: &Path) {
    let shared = Arc::new(Shared::new(store, data_dir.to_path_buf()));
    let spawned = std::thread::Builder::new()
        .name("zephium-sync".into())
        .spawn(move || supervise(&shared));
    if spawned.is_err() {
        eprintln!("sync: the listener thread could not start");
    }
}

/// A listener on one fixed address, for local tests and `zephium-sync serve
/// --test-bind`. It stops when dropped.
pub struct FixedServer {
    addr: SocketAddr,
    listener: Option<Listener>,
}

impl FixedServer {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for FixedServer {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.stop();
        }
    }
}

/// Listens on `addr` at once, paired devices or not; each request still
/// needs a paired device and sync on. Only loopback addresses are taken.
pub fn serve_fixed(
    store: SharedStore,
    data_dir: &Path,
    addr: SocketAddr,
) -> std::io::Result<FixedServer> {
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a fixed test address must be loopback",
        ));
    }
    let shared = Arc::new(Shared::new(store, data_dir.to_path_buf()));
    let listener = Listener::bind(addr, shared)?;
    Ok(FixedServer {
        addr: listener.addr,
        listener: Some(listener),
    })
}

struct Shared {
    store: SharedStore,
    data_dir: PathBuf,
    /// One sync exchange at a time, so two never interleave their writes.
    sync_lock: Mutex<()>,
    replay: Mutex<ReplayGuard>,
    session: Mutex<Option<(Instant, Vec<u8>)>>,
    connections: AtomicUsize,
    per_peer: Mutex<HashMap<IpAddr, usize>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    fn new(store: SharedStore, data_dir: PathBuf) -> Self {
        Self {
            store,
            data_dir,
            sync_lock: Mutex::new(()),
            replay: Mutex::new(ReplayGuard::default()),
            session: Mutex::new(None),
            connections: AtomicUsize::new(0),
            per_peer: Mutex::new(HashMap::new()),
        }
    }

    /// The sidecar, or None before anything was ever paired.
    fn sidecar(&self) -> Option<Sidecar> {
        if !self.data_dir.join(SIDECAR_FILE).is_file() {
            return None;
        }
        Sidecar::open(&self.data_dir).ok()
    }

    /// Listen only while a device is paired and sync is on. Pairings left
    /// unused too long go first.
    fn should_listen(&self, now: i64) -> bool {
        self.sidecar().is_some_and(|sidecar| {
            let _ = sidecar.purge_expired_links(now);
            sidecar.enabled().unwrap_or(false) && sidecar.has_devices().unwrap_or(false)
        })
    }
}

fn supervise(shared: &Arc<Shared>) {
    let mut listeners: BTreeMap<SocketAddr, Listener> = BTreeMap::new();
    // Addresses whose bind failure was already reported.
    let mut failed: BTreeSet<SocketAddr> = BTreeSet::new();
    loop {
        let wanted: Vec<SocketAddr> = if shared.should_listen(auth::now_unix()) {
            tailnet::local_addresses()
                .into_iter()
                .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
                .collect()
        } else {
            Vec::new()
        };
        let gone: Vec<SocketAddr> = listeners
            .keys()
            .filter(|addr| !wanted.contains(addr))
            .copied()
            .collect();
        for addr in gone {
            if let Some(listener) = listeners.remove(&addr) {
                listener.stop();
            }
        }
        failed.retain(|addr| wanted.contains(addr));
        for addr in wanted {
            if listeners.contains_key(&addr) {
                continue;
            }
            match Listener::bind(addr, Arc::clone(shared)) {
                Ok(listener) => {
                    failed.remove(&addr);
                    listeners.insert(addr, listener);
                }
                Err(error) => {
                    if failed.insert(addr) {
                        eprintln!("sync: cannot listen on a tailnet address: {error}");
                    }
                }
            }
        }
        wait_for_rescan(RESCAN);
    }
}

struct Listener {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Listener {
    fn bind(addr: SocketAddr, shared: Arc<Shared>) -> std::io::Result<Self> {
        let socket = TcpListener::bind(addr)?;
        socket.set_nonblocking(true)?;
        let addr = socket.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("zephium-sync-accept".into())
            .spawn(move || accept_loop(&socket, &shared, &flag))?;
        Ok(Self { addr, stop, thread })
    }

    /// Stops accepting and waits for the accept thread, at most one wait.
    fn stop(self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

enum Wait {
    Readable,
    TimedOut,
    Failed,
}

/// Waits up to `ACCEPT_WAIT_MS` for a connection on `listener`.
fn wait_readable(listener: &TcpListener) -> Wait {
    let mut poll = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `poll` is one valid pollfd naming the listener's descriptor,
    // which stays open for the whole call.
    let ready = unsafe { libc::poll(&mut poll, 1, ACCEPT_WAIT_MS) };
    match ready {
        0 => Wait::TimedOut,
        1.. if poll.revents & libc::POLLIN != 0 => Wait::Readable,
        _ => Wait::Failed,
    }
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>, stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        match wait_readable(listener) {
            Wait::Readable => {}
            Wait::TimedOut => continue,
            // An interrupted wait or a socket error: pause instead of spinning.
            Wait::Failed => {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
        }
        match listener.accept() {
            Ok((stream, peer)) => dispatch(stream, peer.ip(), shared),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            // Out of descriptors or similar: wait instead of spinning.
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

impl Shared {
    /// Takes a connection slot for `peer`; false when none is free.
    fn admit(&self, peer: IpAddr) -> bool {
        let mut per_peer = lock(&self.per_peer);
        let held = per_peer.get(&peer).copied().unwrap_or(0);
        if held >= MAX_CONNECTIONS_PER_PEER {
            return false;
        }
        if self.connections.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
            self.connections.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        per_peer.insert(peer, held + 1);
        true
    }

    fn release(&self, peer: IpAddr) {
        let mut per_peer = lock(&self.per_peer);
        if let Some(held) = per_peer.get_mut(&peer) {
            *held = held.saturating_sub(1);
            if *held == 0 {
                per_peer.remove(&peer);
            }
        }
        self.connections.fetch_sub(1, Ordering::AcqRel);
    }
}

fn dispatch(stream: TcpStream, peer: IpAddr, shared: &Arc<Shared>) {
    if !shared.admit(peer) {
        return;
    }
    let worker = Arc::clone(shared);
    let spawned = std::thread::Builder::new()
        .name("zephium-sync-request".into())
        .spawn(move || {
            serve_connection(&stream, &worker);
            worker.release(peer);
        });
    if spawned.is_err() {
        shared.release(peer);
    }
}

fn serve_connection(stream: &TcpStream, shared: &Shared) {
    let configured = stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(IO_TIMEOUT)))
        .and_then(|()| stream.set_write_timeout(Some(IO_TIMEOUT)));
    if configured.is_ok() {
        let deadline = Instant::now() + EXCHANGE_DEADLINE;
        let mut reader = BufReader::new(http::DeadlineStream::new(stream, deadline, IO_TIMEOUT));
        if let Some(reply) = respond(shared, &mut reader, deadline, auth::now_unix()) {
            let mut writer = stream;
            let reply_ts = auth::now_unix();
            let ts = reply_ts.to_string();
            let signature;
            let mut headers = Vec::new();
            if let Some(signer) = &reply.signer {
                signature = auth::sign(
                    &signer.secret,
                    auth::REPLY_METHOD,
                    &signer.path,
                    reply_ts,
                    &signer.nonce,
                    &reply.body,
                );
                headers.push((auth::HEADER_TS, ts.as_str()));
                headers.push((auth::HEADER_SIG, signature.as_str()));
            }
            let _ = http::write_response(&mut writer, reply.status, &headers, &reply.body);
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

struct Signer {
    secret: zeroize::Zeroizing<Vec<u8>>,
    path: String,
    nonce: String,
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    /// Set once the request proved its device; the reply is then signed.
    signer: Option<Signer>,
}

fn plain(status: u16, error: &str) -> Reply {
    Reply {
        status,
        body: format!(r#"{{"error":"{error}"}}"#).into_bytes(),
        signer: None,
    }
}

fn unauthorized() -> Reply {
    plain(401, "unauthorized")
}

fn http_failure(error: &HttpError) -> Option<Reply> {
    match error {
        HttpError::Malformed => Some(plain(400, "malformed")),
        HttpError::TooLarge => Some(plain(413, "too_large")),
        HttpError::TimedOut => Some(plain(408, "timed_out")),
        HttpError::Io => None,
    }
}

/// The request's auth headers, when each is present and well formed.
struct Claim<'a> {
    device: &'a str,
    ts: i64,
    nonce: &'a str,
    signature: &'a str,
}

fn claim(head: &Head) -> Option<Claim<'_>> {
    let short_token = |text: &&str| {
        !text.is_empty()
            && text.len() <= MAX_ID_CHARS
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    Some(Claim {
        device: head.header(auth::HEADER_DEVICE).filter(short_token)?,
        ts: head.header(auth::HEADER_TS)?.parse().ok()?,
        nonce: head.header(auth::HEADER_NONCE).filter(short_token)?,
        signature: head.header(auth::HEADER_SIG).filter(short_token)?,
    })
}

/// Reads and answers one request; None when the peer went away.
fn respond<R: Read>(
    shared: &Shared,
    reader: &mut BufReader<R>,
    deadline: Instant,
    now: i64,
) -> Option<Reply> {
    let head = match http::read_head(reader, deadline) {
        Ok(head) => head,
        Err(error) => return http_failure(&error),
    };
    let [method, path, version] = &head.start;
    if version != "HTTP/1.1" {
        return Some(plain(400, "malformed"));
    }
    let Some(claim) = claim(&head) else {
        return Some(unauthorized());
    };
    if !auth::timestamp_fresh(claim.ts, now) {
        return Some(unauthorized());
    }
    let Some(sidecar) = shared.sidecar() else {
        return Some(unauthorized());
    };
    // An expired pairing is removed here and never answered.
    match sidecar.link_state(claim.device, now) {
        Ok(LinkState::Waiting { .. } | LinkState::Linked) => {}
        Ok(LinkState::Expired | LinkState::Gone) => return Some(unauthorized()),
        Err(_) => return Some(plain(500, "state")),
    }
    let secret = match sidecar.device_secret(claim.device) {
        Ok(Some(secret)) => secret,
        Ok(None) => return Some(unauthorized()),
        Err(_) => return Some(plain(500, "state")),
    };
    let length = match head.content_length(MAX_BODY_BYTES) {
        Ok(length) => length,
        Err(error) => return http_failure(&error),
    };
    let body = match http::read_body(reader, length, deadline) {
        Ok(body) => body,
        Err(error) => return http_failure(&error),
    };
    if !auth::verify(
        &secret,
        method,
        path,
        claim.ts,
        claim.nonce,
        &body,
        claim.signature,
    ) {
        return Some(unauthorized());
    }
    if !lock(&shared.replay).admit(claim.signature, claim.ts, now) {
        return Some(unauthorized());
    }
    // The device proved its secret: a waiting pairing is now linked.
    if sidecar.finish_link(claim.device).is_err() {
        return Some(plain(500, "state"));
    }
    // The pairing may have been withdrawn or have expired while the request
    // was read: only a device that is linked now is answered.
    match sidecar.link_state(claim.device, now) {
        Ok(LinkState::Linked) => {}
        Ok(_) => return Some(unauthorized()),
        Err(_) => return Some(plain(500, "state")),
    }
    let signer = Signer {
        secret,
        path: path.clone(),
        nonce: claim.nonce.to_owned(),
    };
    let signed = |status: u16, body: Vec<u8>| Reply {
        status,
        body,
        signer: Some(signer),
    };
    if !sidecar.enabled().unwrap_or(false) {
        return Some(signed(503, hub::SYNC_OFF_BODY.to_vec()));
    }
    let result = match (method.as_str(), path.as_str()) {
        ("GET", "/v1/hello") => {
            hub::hello(shared.store.as_ref(), &sidecar).and_then(|hello| encode(&hello))
        }
        ("POST", "/v1/sync") => wire::decode::<SyncRequest>(&body)
            .map_err(HubError::from)
            .and_then(|request| {
                let _one_at_a_time = lock(&shared.sync_lock);
                hub::handle_sync(shared.store.as_ref(), &sidecar, claim.device, request, now)
            })
            .and_then(|response| encode(&response)),
        ("GET", "/v1/session") => session(shared),
        (_, "/v1/hello" | "/v1/sync" | "/v1/session") => {
            return Some(signed(405, br#"{"error":"method"}"#.to_vec()))
        }
        _ => return Some(signed(404, br#"{"error":"not_found"}"#.to_vec())),
    };
    Some(match result {
        Ok(body) => signed(200, body),
        Err(error) => signed(error.status(), br#"{"error":"refused"}"#.to_vec()),
    })
}

fn encode<T: serde::Serialize>(message: &T) -> Result<Vec<u8>, HubError> {
    Ok(wire::encode(message)?)
}

/// The session view, read from the store at most every
/// [`SESSION_MIN_INTERVAL`]: reading it flushes and re-checks the store.
fn session(shared: &Shared) -> Result<Vec<u8>, HubError> {
    let mut cached = lock(&shared.session);
    if let Some((read_at, body)) = cached.as_ref() {
        if read_at.elapsed() < SESSION_MIN_INTERVAL {
            return Ok(body.clone());
        }
    }
    let body = encode(&hub::mac_session(shared.store.as_ref())?)?;
    *cached = Some((Instant::now(), body.clone()));
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{self, PairingLink, SyncError};
    use crate::test_support::{add, set, store_with_profile, visits};
    use std::io::Write;

    struct Fixture {
        _dir: tempfile::TempDir,
        dir: PathBuf,
        mac_store: SharedStore,
        mac_profile: zephium_core::ids::ProfileId,
        server: FixedServer,
        link: PairingLink,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (mac_store, mac_profile) = store_with_profile();
        let sidecar = Sidecar::open(&path).unwrap();
        let device = sidecar.add_device("iphone", 1).unwrap();
        let server = serve_fixed(
            Arc::clone(&mac_store),
            &path,
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap();
        let link = PairingLink::new(
            sidecar.mac_id().unwrap(),
            device.id,
            None,
            vec![server.local_addr().ip()],
            server.local_addr().port(),
            &device.secret,
        )
        .unwrap();
        Fixture {
            _dir: dir,
            dir: path,
            mac_store,
            mac_profile,
            server,
            link,
        }
    }

    /// Sends raw bytes and returns the reply's status.
    fn raw(addr: SocketAddr, request: &[u8]) -> u16 {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request).unwrap();
        let mut reader = BufReader::new(&stream);
        let head = http::read_head(&mut reader, Instant::now() + Duration::from_secs(10)).unwrap();
        head.start[1].parse().unwrap()
    }

    fn signed_request(
        link: &PairingLink,
        secret: &[u8],
        path: &str,
        ts: i64,
        nonce: &str,
        body: &[u8],
        length: Option<usize>,
    ) -> Vec<u8> {
        let sig = auth::sign(secret, "POST", path, ts, nonce, body);
        let length = length.unwrap_or(body.len());
        let mut out = format!(
            "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {length}\r\nX-ZS-Device: {}\r\nX-ZS-Ts: {ts}\r\nX-ZS-Nonce: {nonce}\r\nX-ZS-Sig: {sig}\r\n\r\n",
            link.device_id
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn a_phone_syncs_over_loopback_and_reads_the_session() {
        let fx = fixture();
        let (phone_store, phone_profile) = store_with_profile();
        let phone_dir = tempfile::tempdir().unwrap();
        add(
            fx.mac_store.as_ref(),
            fx.mac_profile,
            &[("https://mac.example/", 1000)],
        );
        add(
            phone_store.as_ref(),
            phone_profile,
            &[("https://phone.example/", 2000)],
        );

        let hello = client::hello(&fx.link).unwrap();
        assert_eq!(hello.mac_id, fx.link.mac_id);
        assert_eq!(hello.profile, Some(fx.mac_profile.to_string()));

        let report =
            client::sync_once(Arc::clone(&phone_store), phone_dir.path(), &fx.link).unwrap();
        assert!(report.complete);
        let expected = set(&[
            ("https://mac.example/", 1000),
            ("https://phone.example/", 2000),
        ]);
        assert_eq!(visits(fx.mac_store.as_ref(), fx.mac_profile), expected);
        assert_eq!(visits(phone_store.as_ref(), phone_profile), expected);
        assert_eq!(
            client::last_sync_at(phone_dir.path(), &fx.link).unwrap(),
            Some(report.synced_at)
        );

        let session = client::fetch_mac_session(&fx.link).unwrap();
        assert_eq!(session.spaces.len(), 1);
        assert_eq!(session.spaces[0].name, "Space");
    }

    #[test]
    fn requests_that_do_not_prove_their_device_are_refused() {
        let fx = fixture();
        let addr = fx.server.local_addr();
        let secret = fx.link.secret().to_vec();
        let now = auth::now_unix();
        let body = br#"{}"#;
        let sync = "/v1/sync";
        let cases: [(&str, Vec<u8>, u16); 8] = [
            (
                "no signature",
                b"GET /v1/hello HTTP/1.1\r\nHost: x\r\n\r\n".to_vec(),
                401,
            ),
            (
                "bad signature",
                signed_request(&fx.link, &[0u8; 32], sync, now, "n1", body, None),
                401,
            ),
            (
                "skewed time",
                signed_request(&fx.link, &secret, sync, now - 121, "n2", body, None),
                401,
            ),
            (
                "future time",
                signed_request(&fx.link, &secret, sync, now + 121, "n3", body, None),
                401,
            ),
            (
                "oversize body",
                signed_request(
                    &fx.link,
                    &secret,
                    sync,
                    now,
                    "n4",
                    b"",
                    Some(MAX_BODY_BYTES + 1),
                ),
                413,
            ),
            (
                "body changed after signing",
                {
                    let mut request =
                        signed_request(&fx.link, &secret, sync, now, "n5", b"{1}", None);
                    let last = request.len() - 2;
                    request[last] = b'2';
                    request
                },
                401,
            ),
            (
                "malformed but signed",
                signed_request(&fx.link, &secret, sync, now, "n6", body, None),
                400,
            ),
            (
                "unknown path",
                signed_request(&fx.link, &secret, "/v1/other", now, "n7", body, None),
                404,
            ),
        ];
        for (name, request, expected) in cases {
            assert_eq!(raw(addr, &request), expected, "{name}");
        }
        // The same signed request twice: the second is a replay.
        let replayed = signed_request(&fx.link, &secret, sync, now, "n8", body, None);
        assert_eq!(raw(addr, &replayed), 400);
        assert_eq!(raw(addr, &replayed), 401, "replay");
    }

    #[test]
    fn revoked_devices_and_sync_off_are_refused() {
        let fx = fixture();
        let sidecar = Sidecar::open(&fx.dir).unwrap();
        sidecar.set_enabled(false).unwrap();
        assert!(matches!(
            client::hello(&fx.link),
            Err(SyncError::MacSyncOff)
        ));
        sidecar.set_enabled(true).unwrap();
        assert!(client::hello(&fx.link).is_ok());
        assert_eq!(sidecar.revoke("iphone").unwrap(), 1);
        assert!(matches!(
            client::hello(&fx.link),
            Err(SyncError::Unauthorized)
        ));
    }

    #[test]
    fn a_reply_not_signed_with_the_device_secret_is_refused() {
        // A peer that answers 200 without knowing the secret.
        let impostor = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = impostor.local_addr().unwrap();
        let answer = std::thread::spawn(move || {
            for sig in ["", "AAAA"] {
                let (stream, _) = impostor.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let head =
                    http::read_head(&mut reader, Instant::now() + Duration::from_secs(10)).unwrap();
                let length = head.content_length(1024).unwrap();
                http::read_body(
                    &mut reader,
                    length,
                    Instant::now() + Duration::from_secs(10),
                )
                .unwrap();
                let hello = br#"{"wire":1,"mac_id":"mac_1","profile":null}"#;
                let ts = auth::now_unix().to_string();
                let mut headers = vec![(auth::HEADER_TS, ts.as_str())];
                if !sig.is_empty() {
                    headers.push((auth::HEADER_SIG, sig));
                }
                let mut writer = &stream;
                http::write_response(&mut writer, 200, &headers, hello).unwrap();
            }
        });
        let link = PairingLink::new(
            "mac_1".into(),
            "dev_1".into(),
            None,
            vec![addr.ip()],
            addr.port(),
            &[3u8; 32],
        )
        .unwrap();
        assert!(
            matches!(client::hello(&link), Err(SyncError::Protocol)),
            "unsigned"
        );
        assert!(
            matches!(client::hello(&link), Err(SyncError::Protocol)),
            "wrong signature"
        );
        answer.join().unwrap();
    }

    /// A pairing made the way Settings makes one, with its link.
    fn pending_link(dir: &Path, server: &FixedServer, name: &str, now: i64) -> PairingLink {
        let sidecar = Sidecar::open(dir).unwrap();
        let device = sidecar.add_pending_device(name, now).unwrap();
        PairingLink::new(
            sidecar.mac_id().unwrap(),
            device.id,
            None,
            vec![server.local_addr().ip()],
            server.local_addr().port(),
            &device.secret,
        )
        .unwrap()
    }

    #[test]
    fn a_new_pairing_waits_links_on_its_first_signed_request_and_expires_unused() {
        let fx = fixture();
        let sidecar = Sidecar::open(&fx.dir).unwrap();
        let now = auth::now_unix();

        // Made now: the code waits, then the device's signed hello links it.
        let phone = pending_link(&fx.dir, &fx.server, "iPhone", now);
        assert!(matches!(
            sidecar.link_state(&phone.device_id, now).unwrap(),
            LinkState::Waiting { .. }
        ));
        client::hello(&phone).unwrap();
        assert_eq!(
            sidecar.link_state(&phone.device_id, now).unwrap(),
            LinkState::Linked
        );

        // A code left unused for ten minutes is refused, and its device goes.
        let late = pending_link(
            &fx.dir,
            &fx.server,
            "iPad",
            now - crate::sidecar::LINK_TTL_SECS,
        );
        assert!(matches!(client::hello(&late), Err(SyncError::Unauthorized)));
        assert!(sidecar.device_secret(&late.device_id).unwrap().is_none());
        assert_eq!(
            sidecar.link_state(&late.device_id, now).unwrap(),
            LinkState::Gone
        );

        // A code whose dialog closed before the device used it is refused.
        let cancelled = pending_link(&fx.dir, &fx.server, "iPad", now);
        assert!(sidecar.cancel_link(&cancelled.device_id).unwrap());
        assert!(matches!(
            client::hello(&cancelled),
            Err(SyncError::Unauthorized)
        ));

        // Removing a linked device cuts it off the same way.
        assert_eq!(sidecar.revoke(&phone.device_id).unwrap(), 1);
        assert!(matches!(
            client::hello(&phone),
            Err(SyncError::Unauthorized)
        ));
    }

    #[test]
    fn only_loopback_is_taken_as_a_fixed_address() {
        let (store, _) = store_with_profile();
        let dir = tempfile::tempdir().unwrap();
        assert!(serve_fixed(store, dir.path(), "0.0.0.0:0".parse().unwrap()).is_err());
    }

    #[test]
    fn nothing_listens_until_a_device_is_paired_and_sync_is_on() {
        let (store, _) = store_with_profile();
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::new(store, dir.path().to_path_buf());
        assert!(!shared.should_listen(1), "no sidecar");
        let sidecar = Sidecar::open(dir.path()).unwrap();
        assert!(!shared.should_listen(1), "no device");
        sidecar.add_device("iphone", 1).unwrap();
        assert!(shared.should_listen(1));
        sidecar.set_enabled(false).unwrap();
        assert!(!shared.should_listen(1), "sync off");
        sidecar.set_enabled(true).unwrap();
        sidecar.revoke("iphone").unwrap();
        sidecar.add_pending_device("ipad", 100).unwrap();
        assert!(shared.should_listen(100), "a waiting pairing listens");
        let expired = 100 + crate::sidecar::LINK_TTL_SECS;
        assert!(!shared.should_listen(expired), "an unused pairing goes");
        assert!(!sidecar.has_devices().unwrap());
    }

    #[test]
    fn one_peer_cannot_take_every_connection_slot() {
        let (store, _) = store_with_profile();
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::new(store, dir.path().to_path_buf());
        let first: IpAddr = "100.64.0.1".parse().unwrap();
        for _ in 0..MAX_CONNECTIONS_PER_PEER {
            assert!(shared.admit(first));
        }
        assert!(!shared.admit(first), "per-peer bound");
        let mut others = 0;
        for last in 2..=20u8 {
            if shared.admit(IpAddr::from([100, 64, 0, last])) {
                others += 1;
            }
        }
        assert_eq!(
            others,
            MAX_CONNECTIONS - MAX_CONNECTIONS_PER_PEER,
            "global bound"
        );
        shared.release(first);
        assert!(shared.admit(first), "a released slot is free again");
    }
}
