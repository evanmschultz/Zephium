//! The phone side of sync: the pairing link, one sync run against the Mac,
//! the Mac's session view, history deletions that must reach the Mac, and
//! the library and presence exchange ([`sync_state`]).
//!
//! Every call blocks its thread and bounds its own time, so a phone calls
//! these from a plain worker thread.

use std::collections::HashSet;
use std::fmt;
use std::io::{BufReader, Read};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant};

use zephium_core::ids::ProfileId;
use zephium_core::ports::store::Store;
use zeroize::Zeroizing;

use crate::auth::{self, RandomError, NONCE_BYTES, SECRET_BYTES};
use crate::history::{self, ProfileError};
use crate::http::{self, HttpError};
use crate::library::{MergeReport, PhoneLibrary, QueuedOp};
use crate::presence::{DeviceView, Presence};
use crate::sidecar::{Origins, Peer, Sidecar, SidecarError, LOCAL_ORIGIN, MAC_ORIGIN};
use crate::tailnet;
use crate::wire::{
    self, Hello, LinkRequest, MacSession, NotApproved, StateRequest, StateResponse, SyncRequest,
    SyncResponse, Tombstone, WIRE_VERSION,
};
use crate::SharedStore;

/// The link scheme `zephium-sync pair` prints.
pub const LINK_SCHEME: &str = "zephium-sync";
/// Longest pairing link accepted.
pub const MAX_LINK_CHARS: usize = 2048;
/// Addresses one link may carry.
const MAX_LINK_IPS: usize = 8;
/// How long one connection attempt to one address may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a read or write may stall.
const IO_TIMEOUT: Duration = Duration::from_secs(15);
/// How long one whole request and reply may take.
const EXCHANGE_DEADLINE: Duration = Duration::from_secs(60);
/// Exchanges one sync run makes at most; the next run goes on from there.
const MAX_ROUNDS: u32 = 64;

/// What a pairing link names: the Mac, this device and its secret.
#[derive(Clone)]
pub struct PairingLink {
    pub mac_id: String,
    pub device_id: String,
    /// The Mac's MagicDNS name, when it has one.
    pub host: Option<String>,
    /// The Mac's tailnet addresses (loopback only for local tests).
    pub ips: Vec<IpAddr>,
    pub port: u16,
    secret: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingLink")
            .field("mac_id", &self.mac_id)
            .field("device_id", &self.device_id)
            .field("host", &self.host)
            .field("ips", &self.ips)
            .field("port", &self.port)
            .field("secret", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("this is not a Zephium pairing link")]
    NotALink,
    #[error("this pairing link is from another Zephium version")]
    Version,
    #[error("the pairing link misses its {0}")]
    Missing(&'static str),
    #[error("the pairing link has a bad {0}")]
    Invalid(&'static str),
}

fn allowed_ip(ip: IpAddr) -> bool {
    tailnet::is_tailnet(ip) || ip.is_loopback()
}

impl PairingLink {
    /// Builds a link; the address checks match [`Self::parse`].
    pub fn new(
        mac_id: String,
        device_id: String,
        host: Option<String>,
        ips: Vec<IpAddr>,
        port: u16,
        secret: &[u8],
    ) -> Result<Self, LinkError> {
        let link = Self {
            mac_id,
            device_id,
            host,
            ips,
            port,
            secret: Zeroizing::new(secret.to_vec()),
        };
        link.check()?;
        Ok(link)
    }

    fn check(&self) -> Result<(), LinkError> {
        if !wire::valid_id(&self.mac_id) {
            return Err(LinkError::Invalid("Mac id"));
        }
        if !wire::valid_id(&self.device_id) {
            return Err(LinkError::Invalid("device id"));
        }
        if self.secret.len() != SECRET_BYTES {
            return Err(LinkError::Invalid("secret"));
        }
        if self.port == 0 {
            return Err(LinkError::Invalid("port"));
        }
        if self
            .host
            .as_deref()
            .is_some_and(|host| !tailnet::is_magicdns_name(host))
        {
            return Err(LinkError::Invalid("host"));
        }
        if self.ips.len() > MAX_LINK_IPS || !self.ips.iter().copied().all(allowed_ip) {
            return Err(LinkError::Invalid("address"));
        }
        if self.host.is_none() && self.ips.is_empty() {
            return Err(LinkError::Missing("address"));
        }
        Ok(())
    }

    /// Reads a `zephium-sync://pair?...` link.
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        let text = text.trim();
        if text.len() > MAX_LINK_CHARS {
            return Err(LinkError::NotALink);
        }
        let url = url::Url::parse(text).map_err(|_| LinkError::NotALink)?;
        if url.scheme() != LINK_SCHEME || url.host_str() != Some("pair") {
            return Err(LinkError::NotALink);
        }
        let mut fields: [Option<String>; 7] = Default::default();
        const KEYS: [&str; 7] = ["v", "mac", "device", "host", "ips", "port", "secret"];
        for (key, value) in url.query_pairs() {
            let Some(slot) = KEYS.iter().position(|known| *known == key) else {
                continue;
            };
            if fields[slot].replace(value.into_owned()).is_some() {
                return Err(LinkError::Invalid("field: it is given twice"));
            }
        }
        let [version, mac, device, host, ips, port, secret] = fields;
        if version.as_deref() != Some("1") {
            return Err(LinkError::Version);
        }
        let secret = Zeroizing::new(secret.ok_or(LinkError::Missing("secret"))?);
        let secret = Zeroizing::new(auth::unb64(&secret).ok_or(LinkError::Invalid("secret"))?);
        let ips = match ips.as_deref() {
            None | Some("") => Vec::new(),
            Some(list) => list
                .split(',')
                .map(|ip| {
                    ip.parse::<IpAddr>()
                        .map_err(|_| LinkError::Invalid("address"))
                })
                .collect::<Result<_, _>>()?,
        };
        let port = match port {
            None => crate::DEFAULT_PORT,
            Some(port) => port.parse().map_err(|_| LinkError::Invalid("port"))?,
        };
        let link = Self {
            mac_id: mac.ok_or(LinkError::Missing("Mac id"))?,
            device_id: device.ok_or(LinkError::Missing("device id"))?,
            host: host.filter(|host| !host.is_empty()),
            ips,
            port,
            secret,
        };
        link.check()?;
        Ok(link)
    }

    /// The link as text. It carries the device secret.
    pub fn to_link_string(&self) -> Zeroizing<String> {
        let ips: Vec<String> = self.ips.iter().map(IpAddr::to_string).collect();
        Zeroizing::new(format!(
            "{LINK_SCHEME}://pair?v=1&mac={}&device={}&host={}&ips={}&port={}&secret={}",
            self.mac_id,
            self.device_id,
            self.host.as_deref().unwrap_or(""),
            ips.join(","),
            self.port,
            auth::b64(&self.secret),
        ))
    }

    pub(crate) fn secret(&self) -> &[u8] {
        &self.secret
    }

    /// The six digits this device shows while the owner approves it, from
    /// its `share` and the Mac's `value` ([`auth::pairing_code`]).
    pub fn pairing_code(&self, share: &str, value: &str) -> String {
        auth::pairing_code(&self.secret, &self.device_id, share, value)
    }

    /// The same link with the key this device signs with once it asked to
    /// link with `share` and the Mac answered `value`
    /// ([`auth::linked_secret`]). It is the link kept once approved.
    pub fn linked(&self, share: &str, value: &str) -> Self {
        Self {
            secret: auth::linked_secret(&self.secret, &self.device_id, share, value),
            ..self.clone()
        }
    }
}

/// A new random share for asking to link.
pub fn new_share() -> Result<String, RandomError> {
    Ok(auth::b64(&auth::random_bytes::<{ auth::SHARE_BYTES }>()?))
}

/// The Mac's answer to a request to link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    /// The Mac's half of the code and the key.
    pub value: String,
    /// When the request stops waiting, in Unix seconds.
    pub expires_at: Option<i64>,
}

/// Asks the Mac to link this device, signed with the secret the code
/// carried. `share` is this device's random share ([`new_share`]); `model`
/// says what it is, such as "iPhone". Asking again with the same share
/// answers the same value.
pub fn ask_to_link(
    link: &PairingLink,
    share: &str,
    model: Option<&str>,
) -> Result<Asked, SyncError> {
    let request = LinkRequest {
        wire: WIRE_VERSION,
        device_id: link.device_id.clone(),
        share: share.to_owned(),
        model: model.map(str::to_owned),
    };
    request.validate()?;
    let body = wire::encode(&request)?;
    match Connection::new(link).exchange("POST", "/v1/link", &body) {
        Err(SyncError::NotApproved {
            value: Some(value),
            expires_at,
        }) => Ok(Asked { value, expires_at }),
        Err(SyncError::NotApproved { value: None, .. }) | Ok(_) => Err(SyncError::Protocol),
        Err(error) => Err(error),
    }
}

/// Tells the Mac this device no longer asks to link, so the owner cannot
/// approve it: sign with the key the request made ([`PairingLink::linked`])
/// once the Mac answered, else with the link the code carried.
pub fn withdraw_link(link: &PairingLink) -> Result<(), SyncError> {
    Connection::new(link)
        .exchange("POST", wire::WITHDRAW_PATH, &[])
        .map(|_| ())
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("Mac not reachable – is Tailscale on?")]
    Unreachable,
    #[error("the Mac no longer accepts this device; pair it again")]
    Unauthorized,
    /// The owner has not approved this device on the Mac yet. `value` is the
    /// Mac's half of the code, in its answer to the request to link.
    #[error("the Mac has not approved this device yet")]
    NotApproved {
        value: Option<String>,
        expires_at: Option<i64>,
    },
    #[error("another device already used this code; show a new code on your Mac")]
    CodeUsed,
    #[error("the Mac has sync turned off")]
    MacSyncOff,
    #[error("the Mac could not sync now (HTTP {0})")]
    MacFailed(u16),
    #[error("the Mac sent a reply this version cannot use")]
    Protocol,
    #[error("the Mac sent a reply for another pairing")]
    WrongMac,
    #[error("this device's history refused the change")]
    Store,
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error(transparent)]
    State(#[from] SidecarError),
    #[error(transparent)]
    Random(#[from] RandomError),
}

impl From<wire::WireError> for SyncError {
    fn from(_: wire::WireError) -> Self {
        Self::Protocol
    }
}

/// What one sync run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub rounds: u32,
    pub sent_visits: usize,
    pub received_visits: usize,
    /// Received visits that were new here.
    pub imported_visits: u32,
    pub sent_tombstones: usize,
    pub received_tombstones: usize,
    /// False when the run stopped at its round bound with more waiting.
    pub complete: bool,
    pub synced_at: i64,
}

/// One request and its reply.
pub(crate) trait Transport {
    fn sync(&mut self, request: &SyncRequest) -> Result<SyncResponse, SyncError>;
}

/// Syncs history both ways with the Mac the link names, until nothing more
/// waits or the round bound is reached.
pub fn sync_once(
    store: SharedStore,
    sidecar_dir: &Path,
    link: &PairingLink,
) -> Result<SyncReport, SyncError> {
    let sidecar = Sidecar::open(sidecar_dir)?;
    let mut transport = HttpTransport {
        connection: Connection::new(link),
    };
    run_sync(
        store.as_ref(),
        &sidecar,
        &link.mac_id,
        &link.device_id,
        &mut transport,
    )
}

/// The Mac's saved spaces with their Favorites, Pinned and Today tabs. The
/// Mac reads its session at most twice a minute; ask when a person looks.
pub fn fetch_mac_session(link: &PairingLink) -> Result<MacSession, SyncError> {
    let body = Connection::new(link).exchange("GET", "/v1/session", &[])?;
    let session: MacSession = wire::decode(&body)?;
    session.validate()?;
    Ok(session)
}

/// Checks the link against its Mac and returns the Mac's greeting.
pub fn hello(link: &PairingLink) -> Result<Hello, SyncError> {
    let body = Connection::new(link).exchange("GET", "/v1/hello", &[])?;
    let hello: Hello = wire::decode(&body)?;
    hello.validate()?;
    if hello.mac_id != link.mac_id {
        return Err(SyncError::WrongMac);
    }
    Ok(hello)
}

/// Starts this device's sync position for the link's Mac. Deletions made
/// before pairing stay on this device: they are never sent to a Mac paired
/// after them, where they would remove the Mac's own history.
pub fn begin_pairing(sidecar_dir: &Path, link: &PairingLink) -> Result<(), SyncError> {
    peer_for(&Sidecar::open(sidecar_dir)?, &link.mac_id)?;
    Ok(())
}

/// The stored position for `mac_id`; a Mac seen for the first time starts
/// after every tombstone already kept here.
fn peer_for(sidecar: &Sidecar, mac_id: &str) -> Result<Peer, SidecarError> {
    let mut peer = sidecar.peer(mac_id)?;
    if !sidecar.has_peer(mac_id)? {
        peer.sent_tombstone_cursor = sidecar.last_tombstone_seq()?;
        sidecar.save_peer(&peer)?;
    }
    Ok(peer)
}

/// When this device last finished a sync exchange with the link's Mac.
pub fn last_sync_at(sidecar_dir: &Path, link: &PairingLink) -> Result<Option<i64>, SyncError> {
    Ok(Sidecar::open(sidecar_dir)?.peer(&link.mac_id)?.last_sync)
}

/// Forgets addresses here and keeps a tombstone for each, so the next sync
/// forgets their visits up to now on the Mac too. Returns the rows removed.
pub fn forget_history(
    store: &dyn Store,
    profile: ProfileId,
    sidecar_dir: &Path,
    urls: &[String],
) -> Result<u32, SyncError> {
    let sidecar = Sidecar::open(sidecar_dir)?;
    let removed = history::forget_urls(store, profile, urls).ok_or(SyncError::Store)?;
    let at = auth::now_unix();
    for url in urls {
        let tombstone = Tombstone::ForgetUrl {
            url: url.clone(),
            at,
        };
        if tombstone.is_valid() {
            sidecar.add_tombstone(LOCAL_ORIGIN, &tombstone)?;
        }
    }
    Ok(removed)
}

/// Clears visits with `start <= visited_at < end` here and keeps a
/// tombstone so the next sync clears the same range on the Mac.
pub fn clear_history(
    store: &dyn Store,
    profile: ProfileId,
    sidecar_dir: &Path,
    start: i64,
    end: i64,
) -> Result<(), SyncError> {
    // A range that reaches into the future would drop new visits everywhere.
    let end = end.min(auth::now_unix() + auth::MAX_CLOCK_SKEW_SECS);
    let tombstone = Tombstone::ClearRange { start, end };
    if !tombstone.is_valid() {
        return Err(SyncError::Store);
    }
    let sidecar = Sidecar::open(sidecar_dir)?;
    if !history::apply_tombstone(store, profile, &tombstone) {
        return Err(SyncError::Store);
    }
    sidecar.add_tombstone(LOCAL_ORIGIN, &tombstone)?;
    Ok(())
}

pub(crate) fn run_sync(
    store: &dyn Store,
    sidecar: &Sidecar,
    mac_id: &str,
    device_id: &str,
    transport: &mut dyn Transport,
) -> Result<SyncReport, SyncError> {
    let profile = history::primary_profile(store)?;
    let profile_text = profile.to_string();
    let mut peer = peer_for(sidecar, mac_id)?;
    if peer.local_profile.as_deref() != Some(profile_text.as_str()) {
        peer.local_profile = Some(profile_text);
        peer.local_cursor = 0;
        sidecar.drop_echoes(None)?;
    }
    let mut report = SyncReport::default();
    while report.rounds < MAX_ROUNDS {
        report.rounds += 1;
        // Rows imported from the Mac are never sent back: the Mac may have
        // forgotten them since, and an echo would bring them back there.
        let echoes = sidecar.echoes_after(peer.local_cursor)?;
        // A phone records a visit with its final title, so nothing is held.
        let export = history::export_after(store, profile, peer.local_cursor, None, &echoes)
            .map_err(|_| SyncError::Store)?;
        let local =
            sidecar.tombstones_after(peer.sent_tombstone_cursor, Origins::Only(LOCAL_ORIGIN))?;
        let request = SyncRequest {
            wire: WIRE_VERSION,
            device_id: device_id.to_owned(),
            mac_profile: peer.mac_profile.clone(),
            mac_cursor: peer.mac_cursor,
            tombstone_cursor: peer.tombstone_cursor,
            visits: export.visits,
            tombstones: local.tombstones,
        };
        let response = transport.sync(&request)?;
        response.validate()?;
        report.sent_visits += request.visits.len();
        report.sent_tombstones += request.tombstones.len();

        for tombstone in &response.tombstones {
            if sidecar.has_tombstone(tombstone)? {
                continue;
            }
            if !history::apply_tombstone(store, profile, tombstone) {
                return Err(SyncError::Store);
            }
            sidecar.add_tombstone(MAC_ORIGIN, tombstone)?;
        }
        report.received_tombstones += response.tombstones.len();
        report.received_visits += response.visits.len();
        let received: HashSet<(String, i64)> = response
            .visits
            .iter()
            .map(|visit| (visit.url.clone(), visit.visited_at))
            .collect();
        let top = history::top_id(store, profile).map_err(|_| SyncError::Store)?;
        let coverage = sidecar.coverage()?;
        let imported =
            history::import(store, profile, response.visits, &coverage).ok_or(SyncError::Store)?;
        if imported > 0 {
            let made =
                history::ids_after(store, profile, top, &received).map_err(|_| SyncError::Store)?;
            sidecar.add_echoes(&made)?;
        }
        report.imported_visits = report.imported_visits.saturating_add(imported);

        let now = auth::now_unix();
        peer.mac_profile = Some(response.profile);
        peer.mac_cursor = response.mac_cursor;
        peer.tombstone_cursor = response.tombstone_cursor;
        peer.local_cursor = export.cursor;
        peer.sent_tombstone_cursor = local.cursor;
        peer.last_sync = Some(now);
        sidecar.save_peer(&peer)?;
        sidecar.drop_echoes(Some(peer.local_cursor))?;
        report.synced_at = now;
        if !(response.more || export.more || local.more) {
            report.complete = true;
            break;
        }
    }
    Ok(report)
}

/// What one library and presence exchange found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateSync {
    /// The Mac is from before the library; history sync goes on alone.
    Unsupported,
    Synced {
        /// What the merge changed in what this device shows.
        report: MergeReport,
        /// Every other linked device, the Mac first, with its open tabs.
        devices: Vec<DeviceView>,
    },
}

/// One library and presence request and its reply; None when the Mac does
/// not serve the library.
pub(crate) trait StateTransport {
    fn state(&mut self, request: &StateRequest) -> Result<Option<StateResponse>, SyncError>;
}

/// Sends this device's queued library edits and open tabs (None keeps what
/// the Mac has; never pass a private tab) and merges the Mac's answer into
/// `library`. Run it after [`sync_once`]; the caller saves `library`
/// after. `kind` says what this device is, such as "iPad".
pub fn sync_state(
    link: &PairingLink,
    library: &mut PhoneLibrary,
    presence: Option<Presence>,
    kind: Option<&str>,
) -> Result<StateSync, SyncError> {
    let mut transport = HttpTransport {
        connection: Connection::new(link),
    };
    run_state(
        &link.mac_id,
        &link.device_id,
        library,
        presence,
        kind,
        &mut transport,
    )
}

pub(crate) fn run_state(
    mac_id: &str,
    device_id: &str,
    library: &mut PhoneLibrary,
    presence: Option<Presence>,
    kind: Option<&str>,
    transport: &mut dyn StateTransport,
) -> Result<StateSync, SyncError> {
    library.bind(mac_id);
    // A saved file is semi-trusted: an edit that breaks a bound never goes.
    library.queue.retain(QueuedOp::is_valid);
    let request = StateRequest {
        wire: WIRE_VERSION,
        device_id: device_id.to_owned(),
        have: library.version.clone(),
        ops: library.outgoing(),
        presence,
        kind: kind.map(str::to_owned),
    };
    request.validate()?;
    let Some(response) = transport.state(&request)? else {
        return Ok(StateSync::Unsupported);
    };
    response.validate()?;
    let answered_each = response.results.len() == request.ops.len()
        && response
            .results
            .iter()
            .zip(&request.ops)
            .all(|(result, sent)| result.id == sent.id);
    let same_version =
        response.library.is_some() || request.have.as_deref() == Some(response.version.as_str());
    if !answered_each || !same_version {
        return Err(SyncError::Protocol);
    }
    let report = library.merge(response.version, response.library, &response.results);
    Ok(StateSync::Synced {
        report,
        devices: response.devices,
    })
}

struct HttpTransport<'a> {
    connection: Connection<'a>,
}

impl StateTransport for HttpTransport<'_> {
    fn state(&mut self, request: &StateRequest) -> Result<Option<StateResponse>, SyncError> {
        let body = wire::encode(request)?;
        match self.connection.exchange("POST", wire::STATE_PATH, &body) {
            Ok(reply) => Ok(Some(wire::decode(&reply)?)),
            // A Mac from before the library: its signed "not found".
            Err(SyncError::MacFailed(404)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl Transport for HttpTransport<'_> {
    fn sync(&mut self, request: &SyncRequest) -> Result<SyncResponse, SyncError> {
        let body = wire::encode(request)?;
        let reply = self.connection.exchange("POST", "/v1/sync", &body)?;
        Ok(wire::decode(&reply)?)
    }
}

/// Signed exchanges with one Mac, remembering the address that answered.
struct Connection<'a> {
    link: &'a PairingLink,
    last_good: Option<SocketAddr>,
}

impl<'a> Connection<'a> {
    fn new(link: &'a PairingLink) -> Self {
        Self {
            link,
            last_good: None,
        }
    }

    /// The address that answered last, then the stored addresses, as they
    /// need no name lookup, and only then the MagicDNS name. Only tailnet
    /// (or loopback) addresses are ever dialled.
    fn connect(&mut self) -> Result<TcpStream, SyncError> {
        let mut tried = HashSet::new();
        let stored = self.last_good.into_iter().chain(
            self.link
                .ips
                .iter()
                .map(|ip| SocketAddr::new(*ip, self.link.port)),
        );
        for addr in stored {
            if let Some(stream) = self.try_connect(addr, &mut tried) {
                return Ok(stream);
            }
        }
        if let Some(host) = self.link.host.as_deref() {
            let resolved: Vec<SocketAddr> = (host, self.link.port)
                .to_socket_addrs()
                .map(|found| {
                    found
                        .filter(|addr| tailnet::is_tailnet(addr.ip()))
                        .collect()
                })
                .unwrap_or_default();
            for addr in resolved {
                if let Some(stream) = self.try_connect(addr, &mut tried) {
                    return Ok(stream);
                }
            }
        }
        Err(SyncError::Unreachable)
    }

    fn try_connect(
        &mut self,
        addr: SocketAddr,
        tried: &mut HashSet<SocketAddr>,
    ) -> Option<TcpStream> {
        if !allowed_ip(addr.ip()) || !tried.insert(addr) {
            return None;
        }
        let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
        self.last_good = Some(addr);
        Some(stream)
    }

    /// One signed request; returns the verified body of a 200 reply.
    fn exchange(&mut self, method: &str, path: &str, body: &[u8]) -> Result<Vec<u8>, SyncError> {
        let stream = self.connect()?;
        let host = stream
            .peer_addr()
            .map(|addr| addr.to_string())
            .unwrap_or_default();
        let deadline = Instant::now() + EXCHANGE_DEADLINE;
        stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .and_then(|()| stream.set_write_timeout(Some(IO_TIMEOUT)))
            .map_err(|_| SyncError::Unreachable)?;
        let ts = auth::now_unix();
        let nonce = auth::b64(&auth::random_bytes::<NONCE_BYTES>()?);
        let signature = auth::sign(self.link.secret(), method, path, ts, &nonce, body);
        let ts_text = ts.to_string();
        let headers = [
            (auth::HEADER_DEVICE, self.link.device_id.as_str()),
            (auth::HEADER_TS, ts_text.as_str()),
            (auth::HEADER_NONCE, nonce.as_str()),
            (auth::HEADER_SIG, signature.as_str()),
        ];
        let mut writer = &stream;
        http::write_request(&mut writer, method, path, &host, &headers, body)
            .map_err(|_| SyncError::Unreachable)?;
        let mut reader = BufReader::new(http::DeadlineStream::new(&stream, deadline, IO_TIMEOUT));
        let (status, reply_head, reply) = read_reply(&mut reader, deadline)?;
        match status {
            // A refusal for a device not approved yet is signed like a reply:
            // it is checked before it is believed.
            200 | 403 | 409 => {}
            401 => return Err(SyncError::Unauthorized),
            503 if reply.as_slice() == crate::hub::SYNC_OFF_BODY => {
                return Err(SyncError::MacSyncOff)
            }
            other => return Err(SyncError::MacFailed(other)),
        }
        let reply_ts = reply_head
            .header(auth::HEADER_TS)
            .and_then(|ts| ts.parse::<i64>().ok())
            .ok_or(SyncError::Protocol)?;
        let reply_sig = reply_head
            .header(auth::HEADER_SIG)
            .ok_or(SyncError::Protocol)?;
        let genuine = auth::verify(
            self.link.secret(),
            auth::REPLY_METHOD,
            path,
            reply_ts,
            &nonce,
            &reply,
            reply_sig,
        );
        if !genuine {
            return Err(SyncError::Protocol);
        }
        match status {
            403 => {
                let refusal: NotApproved = wire::decode(&reply)?;
                refusal.validate()?;
                Err(SyncError::NotApproved {
                    value: refusal.value,
                    expires_at: refusal.expires_at,
                })
            }
            409 if reply.as_slice() == crate::hub::CODE_USED_BODY => Err(SyncError::CodeUsed),
            409 => Err(SyncError::MacFailed(409)),
            _ => Ok(reply),
        }
    }
}

fn read_reply<R: Read>(
    reader: &mut BufReader<R>,
    deadline: Instant,
) -> Result<(u16, http::Head, Vec<u8>), SyncError> {
    let failed = |error: HttpError| match error {
        HttpError::Io | HttpError::TimedOut => SyncError::Unreachable,
        HttpError::Malformed | HttpError::TooLarge => SyncError::Protocol,
    };
    let head = http::read_head(reader, deadline).map_err(failed)?;
    if head.start[0] != "HTTP/1.1" {
        return Err(SyncError::Protocol);
    }
    let status: u16 = head.start[1].parse().map_err(|_| SyncError::Protocol)?;
    let length = head.content_length(wire::MAX_BODY_BYTES).map_err(failed)?;
    let body = http::read_body(reader, length, deadline).map_err(failed)?;
    Ok((status, head, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub;
    use crate::test_support::{add, set, store_with_profile, visits};

    /// Calls the hub in process, as the server would after checking the
    /// signature.
    struct InProcess<'a> {
        store: &'a dyn Store,
        sidecar: &'a Sidecar,
        now: i64,
    }

    impl Transport for InProcess<'_> {
        fn sync(&mut self, request: &SyncRequest) -> Result<SyncResponse, SyncError> {
            let bytes = wire::encode(request)?;
            let request: SyncRequest = wire::decode(&bytes)?;
            let device = request.device_id.clone();
            hub::handle_sync(self.store, self.sidecar, &device, request, self.now)
                .map_err(|_| SyncError::MacFailed(500))
        }
    }

    struct Device {
        store: SharedStore,
        profile: ProfileId,
        sidecar: Sidecar,
        id: String,
    }

    fn device(mac: &Sidecar, name: &str) -> Device {
        let (store, profile) = store_with_profile();
        let id = mac.add_device(name, 1).unwrap().id;
        Device {
            store,
            profile,
            sidecar: Sidecar::in_memory().unwrap(),
            id,
        }
    }

    fn sync(mac_store: &SharedStore, mac: &Sidecar, device: &Device, now: i64) -> SyncReport {
        let mut transport = InProcess {
            store: mac_store.as_ref(),
            sidecar: mac,
            now,
        };
        let mac_id = mac.mac_id().unwrap();
        run_sync(
            device.store.as_ref(),
            &device.sidecar,
            &mac_id,
            &device.id,
            &mut transport,
        )
        .unwrap()
    }

    const NOW: i64 = 1_800_000_000;

    /// Calls the hub's state exchange in process.
    struct InProcessState<'a> {
        host: &'a dyn crate::library::LibraryHost,
        sidecar: &'a Sidecar,
        now: i64,
    }

    impl StateTransport for InProcessState<'_> {
        fn state(&mut self, request: &StateRequest) -> Result<Option<StateResponse>, SyncError> {
            let bytes = wire::encode(request)?;
            let request: StateRequest = wire::decode(&bytes)?;
            let device = request.device_id.clone();
            let exchange = hub::handle_state(self.host, self.sidecar, &device, request, self.now)
                .map_err(|_| SyncError::MacFailed(500))?;
            let bytes = wire::encode(&exchange.response)?;
            Ok(Some(wire::decode(&bytes)?))
        }
    }

    /// A Mac from before the library.
    struct OldMac;

    impl StateTransport for OldMac {
        fn state(&mut self, _: &StateRequest) -> Result<Option<StateResponse>, SyncError> {
            Ok(None)
        }
    }

    #[test]
    fn two_phones_edit_offline_and_converge_through_the_mac() {
        use crate::library::tests::{id, library};
        use crate::library::{Change, Op, Section};
        let host = crate::test_support::MemoryHost::new(library(), Vec::new());
        let mac = Sidecar::in_memory().unwrap();
        let mac_id = mac.mac_id().unwrap();
        let iphone = mac.add_device("iPhone", 1).unwrap().id;
        let ipad = mac.add_device("iPad", 1).unwrap().id;
        let mut transport = InProcessState {
            host: &host,
            sidecar: &mac,
            now: NOW,
        };
        let mut phone_lib = PhoneLibrary::default();
        let mut pad_lib = PhoneLibrary::default();
        for (device, lib) in [(&iphone, &mut phone_lib), (&ipad, &mut pad_lib)] {
            run_state(&mac_id, device, lib, None, Some("iPhone"), &mut transport).unwrap();
            assert_eq!(
                lib.view().spaces,
                host.library().spaces,
                "each starts with the Mac's"
            );
        }
        // Offline, both rename Work; each adds an Essential; the iPad also
        // removes the kept tab.
        let rename = |to: &str| Op::SpaceUpdate {
            id: id(1),
            name: Some(Change {
                from: "Work".into(),
                to: to.into(),
            }),
            look: None,
        };
        let add = |n, url: &str| Op::ItemAdd {
            id: id(n),
            space: id(1),
            section: Section::Essentials,
            url: url.into(),
            title: "T".into(),
            before: None,
            folder: None,
        };
        phone_lib.edit(rename("Job")).unwrap();
        phone_lib.edit(add(40, "https://phone.example/")).unwrap();
        pad_lib.edit(rename("Office")).unwrap();
        pad_lib.edit(add(41, "https://pad.example/")).unwrap();
        pad_lib
            .edit(Op::ItemRemove {
                id: id(13),
                expect_url: "https://wiki.example/".into(),
            })
            .unwrap();

        let StateSync::Synced { report, .. } =
            run_state(&mac_id, &iphone, &mut phone_lib, None, None, &mut transport).unwrap()
        else {
            panic!("the Mac serves the library");
        };
        assert!(report.declined.is_empty());
        let StateSync::Synced { report, devices } =
            run_state(&mac_id, &ipad, &mut pad_lib, None, None, &mut transport).unwrap()
        else {
            panic!("the Mac serves the library");
        };
        assert_eq!(report.declined.len(), 1, "the second rename lost");
        assert_eq!(devices.len(), 2, "the Mac and the iPhone");
        run_state(&mac_id, &iphone, &mut phone_lib, None, None, &mut transport).unwrap();

        let expected = host.library();
        assert_eq!(phone_lib.view(), pad_lib.view());
        assert_eq!(phone_lib.view().spaces, expected.spaces);
        let work = &expected.spaces[0];
        assert_eq!(work.name, "Job");
        assert_eq!(work.essentials.len(), 4, "both additions merged");
        assert!(work.pinned.is_empty(), "the delete reached every device");
        assert_eq!(
            phone_lib.view().trash.len(),
            1,
            "and is recorded for 30 days"
        );
        assert!(phone_lib.queue.is_empty() && pad_lib.queue.is_empty());
    }

    #[test]
    fn a_phone_with_an_old_mac_keeps_its_library_and_goes_on() {
        use crate::library::tests::id;
        use crate::library::{Op, Section};
        let mut lib = PhoneLibrary::default();
        lib.edit(Op::ItemAdd {
            id: id(40),
            space: id(1),
            section: Section::Pinned,
            url: "https://a.example/".into(),
            title: "A".into(),
            before: None,
            folder: None,
        })
        .unwrap();
        let kept = lib.queue.clone();
        let outcome = run_state("mac_1", "device_1", &mut lib, None, None, &mut OldMac).unwrap();
        assert_eq!(outcome, StateSync::Unsupported);
        assert_eq!(lib.queue, kept, "nothing lost");
    }

    #[test]
    fn an_answer_that_does_not_match_the_request_is_refused() {
        struct Wrong;
        impl StateTransport for Wrong {
            fn state(&mut self, _: &StateRequest) -> Result<Option<StateResponse>, SyncError> {
                Ok(Some(StateResponse {
                    wire: WIRE_VERSION,
                    version: "v9".into(),
                    library: None,
                    results: Vec::new(),
                    devices: Vec::new(),
                }))
            }
        }
        let mut lib = PhoneLibrary {
            mac_id: Some("mac_1".into()),
            version: Some("v1".into()),
            ..PhoneLibrary::default()
        };
        assert!(matches!(
            run_state("mac_1", "device_1", &mut lib, None, None, &mut Wrong),
            Err(SyncError::Protocol)
        ));
        assert_eq!(lib.version.as_deref(), Some("v1"), "untouched");
    }

    #[test]
    fn two_stores_converge_and_a_second_run_moves_nothing() {
        let (mac_store, mac_profile) = store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        let phone = device(&mac, "iphone");
        add(
            mac_store.as_ref(),
            mac_profile,
            &[
                ("https://mac.example/", 1000),
                ("https://both.example/", 2000),
            ],
        );
        add(
            phone.store.as_ref(),
            phone.profile,
            &[
                ("https://phone.example/", 1500),
                ("https://both.example/", 2000),
            ],
        );

        let report = sync(&mac_store, &mac, &phone, NOW);
        assert!(report.complete);
        let expected = set(&[
            ("https://mac.example/", 1000),
            ("https://phone.example/", 1500),
            ("https://both.example/", 2000),
        ]);
        assert_eq!(visits(mac_store.as_ref(), mac_profile), expected);
        assert_eq!(visits(phone.store.as_ref(), phone.profile), expected);

        // Nothing the phone received goes back, so nothing moves again.
        let again = sync(&mac_store, &mac, &phone, NOW + 10);
        assert_eq!((again.sent_visits, again.received_visits), (0, 0));
        assert_eq!(visits(mac_store.as_ref(), mac_profile), expected);
        let third = sync(&mac_store, &mac, &phone, NOW + 20);
        assert_eq!((third.sent_visits, third.received_visits), (0, 0));
    }

    #[test]
    fn the_mac_holds_a_visit_until_its_title_settles() {
        let (mac_store, mac_profile) = store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        let phone = device(&mac, "iphone");
        add(
            mac_store.as_ref(),
            mac_profile,
            &[
                ("https://old.example/", NOW - 500),
                ("https://fresh.example/", NOW - 10),
            ],
        );
        sync(&mac_store, &mac, &phone, NOW);
        assert_eq!(
            visits(phone.store.as_ref(), phone.profile),
            set(&[("https://old.example/", NOW - 500)])
        );
        sync(&mac_store, &mac, &phone, NOW + 100);
        assert_eq!(
            visits(phone.store.as_ref(), phone.profile),
            set(&[
                ("https://old.example/", NOW - 500),
                ("https://fresh.example/", NOW - 10)
            ])
        );
    }

    #[test]
    fn visits_from_one_phone_reach_another_through_the_mac() {
        let (mac_store, mac_profile) = store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        let iphone = device(&mac, "iphone");
        let ipad = device(&mac, "ipad");
        add(
            mac_store.as_ref(),
            mac_profile,
            &[("https://mac.example/", 5000)],
        );
        // The iPad syncs first, so its Mac cursor passes every Mac visit.
        sync(&mac_store, &mac, &ipad, NOW);
        // The iPhone browsed offline long ago: its visit is older than all.
        add(
            iphone.store.as_ref(),
            iphone.profile,
            &[("https://offline.example/", 100)],
        );
        sync(&mac_store, &mac, &iphone, NOW + 1);
        sync(&mac_store, &mac, &ipad, NOW + 2);
        let expected = set(&[
            ("https://mac.example/", 5000),
            ("https://offline.example/", 100),
        ]);
        assert_eq!(visits(ipad.store.as_ref(), ipad.profile), expected);
        assert_eq!(visits(iphone.store.as_ref(), iphone.profile), expected);
    }

    #[test]
    fn a_forget_reaches_the_mac_and_other_phones_and_is_bounded_by_its_time() {
        let (mac_store, mac_profile) = store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        let iphone = device(&mac, "iphone");
        let ipad = device(&mac, "ipad");
        let page = "https://forgotten.example/";
        add(
            mac_store.as_ref(),
            mac_profile,
            &[(page, 1000), ("https://kept.example/", 1000)],
        );
        sync(&mac_store, &mac, &iphone, NOW);
        assert!(visits(iphone.store.as_ref(), iphone.profile).contains(&(page.to_owned(), 1000)));

        // The iPad was offline and still holds an old visit to the page.
        add(ipad.store.as_ref(), ipad.profile, &[(page, 900)]);
        // What forget_history does, against the in-memory sidecar.
        let at = auth::now_unix();
        assert!(
            history::forget_urls(iphone.store.as_ref(), iphone.profile, &[page.to_owned()])
                .is_some()
        );
        iphone
            .sidecar
            .add_tombstone(
                LOCAL_ORIGIN,
                &Tombstone::ForgetUrl {
                    url: page.to_owned(),
                    at,
                },
            )
            .unwrap();
        sync(&mac_store, &mac, &iphone, NOW + 1);
        assert!(!visits(mac_store.as_ref(), mac_profile)
            .iter()
            .any(|(url, _)| url == page));

        // The iPad's old visit is covered: the Mac drops it, and the iPad
        // forgets the page too.
        sync(&mac_store, &mac, &ipad, NOW + 2);
        assert!(!visits(mac_store.as_ref(), mac_profile)
            .iter()
            .any(|(url, _)| url == page));
        assert!(!visits(ipad.store.as_ref(), ipad.profile)
            .iter()
            .any(|(url, _)| url == page));

        // A visit after the forget is new history and syncs everywhere.
        add(mac_store.as_ref(), mac_profile, &[(page, at + 1000)]);
        sync(&mac_store, &mac, &iphone, at + 2000);
        sync(&mac_store, &mac, &ipad, at + 2001);
        for store in [&iphone, &ipad] {
            assert!(
                visits(store.store.as_ref(), store.profile).contains(&(page.to_owned(), at + 1000))
            );
        }
        assert!(visits(ipad.store.as_ref(), ipad.profile)
            .contains(&("https://kept.example/".to_owned(), 1000)));
    }

    #[test]
    fn a_visit_forgotten_on_the_mac_is_not_sent_back_by_the_phone() {
        let (mac_store, mac_profile) = store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        let phone = device(&mac, "iphone");
        let page = "https://private.example/";
        add(mac_store.as_ref(), mac_profile, &[(page, 1000)]);
        sync(&mac_store, &mac, &phone, NOW);
        assert!(visits(phone.store.as_ref(), phone.profile).contains(&(page.to_owned(), 1000)));

        // The owner forgets the page on the Mac, then the phone syncs twice.
        assert!(
            history::forget_urls(mac_store.as_ref(), mac_profile, &[page.to_owned()]).is_some()
        );
        // The phone browses meanwhile; that visit must still reach the Mac.
        add(
            phone.store.as_ref(),
            phone.profile,
            &[("https://new.example/", 1100)],
        );
        let next = sync(&mac_store, &mac, &phone, NOW + 10);
        assert_eq!(next.sent_visits, 1);
        sync(&mac_store, &mac, &phone, NOW + 20);
        assert_eq!(
            visits(mac_store.as_ref(), mac_profile),
            set(&[("https://new.example/", 1100)])
        );
    }

    #[test]
    fn deletions_made_before_pairing_never_reach_the_mac() {
        let (mac_store, mac_profile) = store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        let phone = device(&mac, "iphone");
        add(
            mac_store.as_ref(),
            mac_profile,
            &[
                ("https://old.example/", 1000),
                ("https://new.example/", NOW - 1000),
            ],
        );
        // "Clear history > All time" and a forget, both before pairing.
        let all = Tombstone::ClearRange {
            start: 0,
            end: NOW + 1,
        };
        assert!(history::apply_tombstone(
            phone.store.as_ref(),
            phone.profile,
            &all
        ));
        phone.sidecar.add_tombstone(LOCAL_ORIGIN, &all).unwrap();
        let forget = Tombstone::ForgetUrl {
            url: "https://old.example/".into(),
            at: NOW,
        };
        phone.sidecar.add_tombstone(LOCAL_ORIGIN, &forget).unwrap();

        let report = sync(&mac_store, &mac, &phone, NOW + 10);
        assert_eq!(report.sent_tombstones, 0);
        let expected = set(&[
            ("https://old.example/", 1000),
            ("https://new.example/", NOW - 1000),
        ]);
        assert_eq!(visits(mac_store.as_ref(), mac_profile), expected);

        // A deletion made after the first sync does reach the Mac.
        let later = Tombstone::ForgetUrl {
            url: "https://new.example/".into(),
            at: NOW + 20,
        };
        phone.sidecar.add_tombstone(LOCAL_ORIGIN, &later).unwrap();
        let report = sync(&mac_store, &mac, &phone, NOW + 30);
        assert_eq!(report.sent_tombstones, 1);
        assert_eq!(
            visits(mac_store.as_ref(), mac_profile),
            set(&[("https://old.example/", 1000)])
        );
    }

    #[test]
    fn pairing_starts_after_the_deletions_already_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (store, profile) = store_with_profile();
        add(store.as_ref(), profile, &[("https://a.example/", 100)]);
        clear_history(store.as_ref(), profile, dir.path(), 0, 200).unwrap();
        let link = PairingLink::new(
            "mac_1".into(),
            "dev_1".into(),
            None,
            vec!["127.0.0.1".parse().unwrap()],
            1,
            &[1u8; SECRET_BYTES],
        )
        .unwrap();
        begin_pairing(dir.path(), &link).unwrap();
        let sidecar = Sidecar::open(dir.path()).unwrap();
        let peer = sidecar.peer("mac_1").unwrap();
        assert_eq!(
            peer.sent_tombstone_cursor,
            sidecar.last_tombstone_seq().unwrap()
        );
        assert!(sidecar
            .tombstones_after(peer.sent_tombstone_cursor, Origins::Only(LOCAL_ORIGIN))
            .unwrap()
            .tombstones
            .is_empty());
    }

    #[test]
    fn a_cleared_range_never_reaches_into_the_future() {
        let dir = tempfile::tempdir().unwrap();
        let (store, profile) = store_with_profile();
        add(store.as_ref(), profile, &[("https://a.example/", 100)]);
        clear_history(store.as_ref(), profile, dir.path(), 0, i64::MAX / 2).unwrap();
        assert!(visits(store.as_ref(), profile).is_empty());
        let page = Sidecar::open(dir.path())
            .unwrap()
            .tombstones_after(0, Origins::Only(LOCAL_ORIGIN))
            .unwrap();
        let [Tombstone::ClearRange { end, .. }] = page.tombstones.as_slice() else {
            panic!("one cleared range: {:?}", page.tombstones);
        };
        assert!(*end <= auth::now_unix() + auth::MAX_CLOCK_SKEW_SECS);
    }

    #[test]
    fn a_cleared_range_reaches_the_mac() {
        let (mac_store, mac_profile) = store_with_profile();
        let mac = Sidecar::in_memory().unwrap();
        let phone = device(&mac, "iphone");
        add(
            mac_store.as_ref(),
            mac_profile,
            &[
                ("https://a.example/", 100),
                ("https://b.example/", 200),
                ("https://c.example/", 300),
            ],
        );
        sync(&mac_store, &mac, &phone, NOW);
        let range = Tombstone::ClearRange {
            start: 150,
            end: 300,
        };
        assert!(history::apply_tombstone(
            phone.store.as_ref(),
            phone.profile,
            &range
        ));
        phone.sidecar.add_tombstone(LOCAL_ORIGIN, &range).unwrap();
        sync(&mac_store, &mac, &phone, NOW + 1);
        let expected = set(&[("https://a.example/", 100), ("https://c.example/", 300)]);
        assert_eq!(visits(mac_store.as_ref(), mac_profile), expected);
        assert_eq!(visits(phone.store.as_ref(), phone.profile), expected);
    }

    #[test]
    fn deletions_on_disk_keep_their_tombstones() {
        let dir = tempfile::tempdir().unwrap();
        let (store, profile) = store_with_profile();
        add(
            store.as_ref(),
            profile,
            &[
                ("https://a.example/", 100),
                ("https://b.example/", 200),
                ("https://c.example/", 300),
            ],
        );
        assert_eq!(
            forget_history(
                store.as_ref(),
                profile,
                dir.path(),
                &["https://a.example/".into()]
            )
            .unwrap(),
            1
        );
        clear_history(store.as_ref(), profile, dir.path(), 200, 250).unwrap();
        assert!(clear_history(store.as_ref(), profile, dir.path(), 5, 4).is_err());
        assert_eq!(
            visits(store.as_ref(), profile),
            set(&[("https://c.example/", 300)])
        );
        let sidecar = Sidecar::open(dir.path()).unwrap();
        let page = sidecar
            .tombstones_after(0, Origins::Only(LOCAL_ORIGIN))
            .unwrap();
        assert_eq!(page.tombstones.len(), 2);
        assert_eq!(
            page.tombstones[1],
            Tombstone::ClearRange {
                start: 200,
                end: 250
            }
        );
    }

    fn link_text(extra: &str) -> String {
        let secret = auth::b64(&[9u8; SECRET_BYTES]);
        format!("zephium-sync://pair?v=1&mac=mac_1&device=dev_1&host=mac.tail1.ts.net&ips=100.64.0.1,fd7a:115c:a1e0::1&port=47821&secret={secret}{extra}")
    }

    #[test]
    fn pairing_links_parse_and_print_the_same() {
        let link = PairingLink::parse(&link_text("")).unwrap();
        assert_eq!(link.mac_id, "mac_1");
        assert_eq!(link.device_id, "dev_1");
        assert_eq!(link.host.as_deref(), Some("mac.tail1.ts.net"));
        assert_eq!(link.ips.len(), 2);
        assert_eq!(link.secret(), &[9u8; SECRET_BYTES]);
        let again = PairingLink::parse(&link.to_link_string()).unwrap();
        assert_eq!(
            again.to_link_string().as_str(),
            link.to_link_string().as_str()
        );
        assert!(!format!("{link:?}").contains(&auth::b64(&[9u8; SECRET_BYTES])));
    }

    #[test]
    fn bad_pairing_links_are_refused() {
        let secret = auth::b64(&[9u8; SECRET_BYTES]);
        let short = auth::b64(&[9u8; 8]);
        let cases = [
            (
                "other scheme",
                format!("https://pair?v=1&mac=m&device=d&ips=100.64.0.1&secret={secret}"),
                LinkError::NotALink,
            ),
            (
                "other action",
                format!("zephium-sync://open?v=1&mac=m&device=d&ips=100.64.0.1&secret={secret}"),
                LinkError::NotALink,
            ),
            (
                "version",
                format!("zephium-sync://pair?v=2&mac=m&device=d&ips=100.64.0.1&secret={secret}"),
                LinkError::Version,
            ),
            (
                "no secret",
                "zephium-sync://pair?v=1&mac=m&device=d&ips=100.64.0.1".to_owned(),
                LinkError::Missing("secret"),
            ),
            (
                "short secret",
                format!("zephium-sync://pair?v=1&mac=m&device=d&ips=100.64.0.1&secret={short}"),
                LinkError::Invalid("secret"),
            ),
            (
                "lan address",
                format!("zephium-sync://pair?v=1&mac=m&device=d&ips=192.168.1.2&secret={secret}"),
                LinkError::Invalid("address"),
            ),
            (
                "public host",
                format!(
                    "zephium-sync://pair?v=1&mac=m&device=d&host=evil.example.com&secret={secret}"
                ),
                LinkError::Invalid("host"),
            ),
            (
                "no address",
                format!("zephium-sync://pair?v=1&mac=m&device=d&secret={secret}"),
                LinkError::Missing("address"),
            ),
            (
                "no device",
                format!("zephium-sync://pair?v=1&mac=m&ips=100.64.0.1&secret={secret}"),
                LinkError::Missing("device id"),
            ),
            (
                "bad id",
                format!(
                    "zephium-sync://pair?v=1&mac=m&device=a%20b&ips=100.64.0.1&secret={secret}"
                ),
                LinkError::Invalid("device id"),
            ),
            (
                "twice",
                format!("{}&mac=other", link_text("")),
                LinkError::Invalid("field: it is given twice"),
            ),
            (
                "port zero",
                link_text("").replace("port=47821", "port=0"),
                LinkError::Invalid("port"),
            ),
        ];
        for (name, text, expected) in cases {
            assert_eq!(PairingLink::parse(&text).err(), Some(expected), "{name}");
        }
        assert!(PairingLink::parse(&"x".repeat(MAX_LINK_CHARS + 1)).is_err());
    }

    #[test]
    fn an_unreachable_mac_says_so() {
        // Port 1 on loopback refuses at once; no tailnet address is dialled.
        let link = PairingLink::new(
            "mac_1".into(),
            "dev_1".into(),
            None,
            vec!["127.0.0.1".parse().unwrap()],
            1,
            &[1u8; SECRET_BYTES],
        )
        .unwrap();
        assert!(matches!(hello(&link), Err(SyncError::Unreachable)));
    }
}
