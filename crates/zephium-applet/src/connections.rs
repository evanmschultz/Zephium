//! Outside AI connections: an OpenAI-compatible API the owner lets one
//! applet reach from this device, so the applet works when its own server
//! (the Mac) is off.
//!
//! A connection is `{name, base, key}`, set up by the owner in Settings ›
//! Applets under that applet. Its name and base are kept in the applet's
//! folder (`connections.json`, owner-only, removed with the applet); its key
//! is kept by a [`KeyStore`] (the iOS Keychain, this device only, after first
//! unlock). The page never sees a key: it lists connections by name and host,
//! and asks Zephium to send a request under one. Zephium joins the base and
//! the page's relative path, adds `Authorization: Bearer <key>`, refuses any
//! credential header from the page, speaks https only, follows no redirect,
//! and bounds every size and time. With `stream: true` the answer's body
//! comes to the page in parts, as [`super::calls::STREAM_EVENT`] events.
//!
//! Each connection has a daily cap of tokens and of requests, set by the
//! owner beside it in Settings and counted on this device ([`usage`]).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use url::Url;

use super::calls::{self, MAX_API_ANSWER};
use super::link::{is_applet_name, Base};
use super::net::{Closer, Limits, NetError, Parts, Request, Streaming, Transport};
use crate::files;

pub mod usage;
pub use usage::{Caps, CapsChange, LocalClock, Meter, Usage};

/// Most connections one applet has.
pub const MAX_CONNECTIONS: usize = 8;
/// Longest base address, in bytes.
pub const MAX_BASE_BYTES: usize = 512;
/// Longest key, in bytes.
pub const MAX_KEY_BYTES: usize = 4096;
/// The file, in the applet's folder.
pub const CONNECTIONS_FILE: &str = "connections.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Longest wait for a whole answer.
pub const ANSWER_TIME: Duration = Duration::from_secs(300);
/// Longest a streamed answer may take, start to end.
pub const STREAM_TIME: Duration = Duration::from_secs(600);
/// Most bytes a streamed answer may carry.
pub const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;
/// Streams open at once, in the whole app.
pub const MAX_STREAMS: usize = 4;
/// Most bytes one stream event carries.
pub const PART_BYTES: usize = 64 * 1024;
/// Shortest time between two stream events: at most 30 a second.
pub const EVENT_GAP: Duration = Duration::from_millis(33);
/// Outside requests one applet may make at once, and per second after that.
pub const REQUEST_BURST: f64 = 30.0;
pub const REQUEST_PER_SECOND: f64 = 1.0;
/// Headers a page may set on an outside request.
const PAGE_HEADERS: [&str; 7] = [
    "content-type",
    "accept",
    "openai-organization",
    "openai-project",
    "openai-beta",
    "http-referer",
    "x-title",
];
/// Answer headers the page sees.
const ANSWER_HEADERS: [&str; 4] = ["content-type", "retry-after", "x-request-id", "location"];

/// A connection name: as an applet name, a lower-case letter, then up to 31
/// lower-case letters, digits or hyphens.
pub fn is_connection_name(name: &str) -> bool {
    is_applet_name(name)
}

/// An outside API's base: an https origin on a domain name, and a path
/// prefix (`""` or such as `/v1`) every request goes under.
#[derive(Clone, PartialEq, Eq)]
pub struct OutsideBase {
    base: Base,
    prefix: String,
}

impl OutsideBase {
    /// Reads `https://host[:port][/prefix]`: no login, query or fragment, a
    /// domain name (no IP address), a prefix of plain characters with no
    /// `..`, `//` or escapes. A trailing slash is dropped.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_BASE_BYTES {
            return Err("the address must be an https address of at most 512 characters".into());
        }
        let after_scheme = text.get(8..).unwrap_or_default();
        if text.contains("..") || text.contains('%') || after_scheme.contains("//") {
            return Err("the address must have no .., // or % in it".into());
        }
        let url = Url::parse(text).map_err(|_| "the address does not read".to_owned())?;
        if url.scheme() != "https" {
            return Err("the address must start with https://".into());
        }
        let Some(url::Host::Domain(host)) = url.host() else {
            return Err("the address must name a server by its domain name".into());
        };
        let host = host.to_ascii_lowercase();
        if !url.username().is_empty() || url.password().is_some() {
            return Err("the address must have no login in it".into());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("the address must have no ? or # part".into());
        }
        let prefix = url.path().trim_end_matches('/').to_owned();
        let plain = prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~/".contains(&b));
        if !plain {
            return Err("the address's path must be plain letters, digits and - . _ ~ /".into());
        }
        Ok(Self {
            base: Base::outside(host, url.port()),
            prefix,
        })
    }

    /// The server's name and port, as a person reads it.
    pub fn host(&self) -> String {
        self.base.authority()
    }

    /// The address as the owner gave it, normalized.
    pub fn text(&self) -> String {
        format!("{}{}", self.base.origin(), self.prefix)
    }

    pub(crate) fn base(&self) -> &Base {
        &self.base
    }

    /// The request target for a checked relative `path`: the prefix, `/`,
    /// the path.
    pub fn target(&self, path: &str) -> String {
        format!("{}/{}", self.prefix, path.trim_start_matches('/'))
    }
}

impl fmt::Debug for OutsideBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text())
    }
}

/// One connection, without its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub name: String,
    pub base: OutsideBase,
    /// Its daily caps.
    pub caps: Caps,
}

/// A connection as Settings shows it: never the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInfo {
    pub name: String,
    pub base: String,
    /// Tokens a day; 0: no cap.
    pub token_cap: u64,
    /// Requests a day; 0: no cap.
    pub request_cap: u64,
    /// Today's use on this device, when the host read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

impl From<&Connection> for ConnectionInfo {
    fn from(c: &Connection) -> Self {
        Self {
            name: c.name.clone(),
            base: c.base.text(),
            token_cap: c.caps.tokens,
            request_cap: c.caps.requests,
            usage: None,
        }
    }
}

impl ConnectionInfo {
    /// The connection with today's use from `meter`.
    pub fn with_usage(c: &Connection, meter: &Meter, clock: &dyn LocalClock) -> Self {
        Self {
            usage: Some(meter.usage(&c.name, c.caps, clock)),
            ..Self::from(c)
        }
    }
}

/// An API key: never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// Checks a key the owner pasted: surrounding space dropped, then one
    /// line of 1 to 4096 printable characters with no space.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty()
            || text.len() > MAX_KEY_BYTES
            || !text.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("the key must be one line of plain characters with no spaces".into());
        }
        Ok(Self(text.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Where keys are kept, by applet and connection name.
pub trait KeyStore: Send + Sync {
    fn put(&self, applet: &str, connection: &str, key: &Key) -> Result<(), String>;
    fn get(&self, applet: &str, connection: &str) -> Result<Option<Key>, String>;
    /// Removing a key that is not there is not an error.
    fn delete(&self, applet: &str, connection: &str) -> Result<(), String>;
    /// Every account a key is kept under, of every applet.
    fn accounts(&self) -> Result<Vec<String>, String>;
}

/// The account a key is kept under.
pub fn key_account(applet: &str, connection: &str) -> String {
    format!("{applet}/{connection}")
}

/// Fields a later build adds are skipped, so a file it wrote still reads
/// here after a downgrade.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptConnection {
    name: String,
    base: String,
    /// Absent in a file written before caps: the defaults.
    #[serde(default = "default_token_cap")]
    token_cap: u64,
    #[serde(default = "default_request_cap")]
    request_cap: u64,
}

fn default_token_cap() -> u64 {
    usage::DEFAULT_TOKEN_CAP
}

fn default_request_cap() -> u64 {
    usage::DEFAULT_REQUEST_CAP
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptFile {
    v: u32,
    connections: Vec<KeptConnection>,
}

/// One applet's connections file.
#[derive(Debug, Clone)]
pub struct ConnectionFile {
    root: PathBuf,
}

impl ConnectionFile {
    /// `root` is the applet's folder.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }

    fn path(&self) -> PathBuf {
        self.root.join(CONNECTIONS_FILE)
    }

    /// The kept connections. A file that exists and does not read is an
    /// error, never an empty list.
    pub fn load(&self) -> Result<Vec<Connection>, String> {
        let path = self.path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let unreadable = || "the list of connections cannot be read".to_owned();
        let kept: KeptFile = files::read_json(&path, MAX_FILE_BYTES).ok_or_else(unreadable)?;
        if kept.v != 1 || kept.connections.len() > MAX_CONNECTIONS {
            return Err(unreadable());
        }
        kept.connections
            .into_iter()
            .map(|k| {
                let base = OutsideBase::parse(&k.base).map_err(|_| unreadable())?;
                if !is_connection_name(&k.name) {
                    return Err(unreadable());
                }
                let caps = Caps::checked(k.token_cap, k.request_cap).map_err(|_| unreadable())?;
                Ok(Connection {
                    name: k.name,
                    base,
                    caps,
                })
            })
            .collect()
    }

    /// Writes the list, owner-only. Only into the applet's folder as it is:
    /// a removed applet's folder is not made again.
    fn save(&self, list: &[Connection]) -> Result<(), String> {
        if !self.root.is_dir() {
            return Err("this applet is not added".into());
        }
        let kept = KeptFile {
            v: 1,
            connections: list
                .iter()
                .map(|c| KeptConnection {
                    name: c.name.clone(),
                    base: c.base.text(),
                    token_cap: c.caps.tokens,
                    request_cap: c.caps.requests,
                })
                .collect(),
        };
        let bytes = serde_json::to_vec_pretty(&kept).map_err(|e| e.to_string())?;
        files::write_private(&self.path(), &bytes)
            .map_err(|e| format!("the connections could not be saved: {e}"))
    }

    /// Forgets every connection and removes every key of `applet`; for an
    /// applet moved to another server, whose page must not use the keys
    /// given to the old one's. The keys go first, by account, so a damaged
    /// list leaves none behind; any failure is an error. Returns the names
    /// the list held, when it read.
    pub fn clear(&self, applet: &str, keys: &dyn KeyStore) -> Result<Vec<String>, String> {
        let names: Vec<String> = self
            .load()
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.name)
            .collect();
        delete_applet_keys(applet, keys)?;
        match std::fs::remove_file(self.path()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("the connections could not be removed: {error}"))
            }
            _ => Ok(names),
        }
    }

    /// Adds connection `name` or changes its base and key. A new one needs
    /// a key; an existing one keeps its key when none is given, unless its
    /// server changes. The key is kept before the list names it. A new one
    /// gets the default caps; an existing one keeps its own.
    pub fn save_one(
        &self,
        applet: &str,
        keys: &dyn KeyStore,
        name: &str,
        base: &str,
        key: Option<&str>,
    ) -> Result<Vec<Connection>, String> {
        self.save_one_with_caps(applet, keys, name, base, key, CapsChange::default())
    }

    /// [`Self::save_one`], also setting the caps `caps` gives (0: no cap);
    /// one not given stays as it was, or the default.
    pub fn save_one_with_caps(
        &self,
        applet: &str,
        keys: &dyn KeyStore,
        name: &str,
        base: &str,
        key: Option<&str>,
        caps: CapsChange,
    ) -> Result<Vec<Connection>, String> {
        if !is_connection_name(name) {
            return Err(
                "the name must be a lower-case letter, then lower-case letters, digits or -, at most 32"
                    .into(),
            );
        }
        let base = OutsideBase::parse(base)?;
        let key = key
            .filter(|k| !k.trim().is_empty())
            .map(Key::parse)
            .transpose()?;
        let mut list = self.load()?;
        let existing = list.iter().position(|c| c.name == name);
        match existing {
            Some(at) => {
                if key.is_none() && list[at].base.host() != base.host() {
                    return Err("enter the key again when the server changes".into());
                }
                list[at].base = base;
                list[at].caps = caps.applied_to(list[at].caps)?;
            }
            None => {
                if key.is_none() {
                    return Err("a new connection needs its key".into());
                }
                if list.len() >= MAX_CONNECTIONS {
                    return Err(format!(
                        "an applet can have at most {MAX_CONNECTIONS} connections"
                    ));
                }
                list.push(Connection {
                    name: name.to_owned(),
                    base,
                    caps: caps.applied_to(Caps::default())?,
                });
            }
        }
        list.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(key) = &key {
            keys.put(applet, name, key)?;
        }
        if let Err(error) = self.save(&list) {
            if existing.is_none() {
                let _ = keys.delete(applet, name);
            }
            return Err(error);
        }
        Ok(list)
    }

    /// Removes connection `name` and its key.
    pub fn remove_one(
        &self,
        applet: &str,
        keys: &dyn KeyStore,
        name: &str,
    ) -> Result<Vec<Connection>, String> {
        let mut list = self.load()?;
        let before = list.len();
        list.retain(|c| c.name != name);
        if list.len() != before {
            self.save(&list)?;
        }
        keys.delete(applet, name)?;
        Ok(list)
    }
}

/// The applet and connection names of a key's account, when it is one.
fn account_names(account: &str) -> Option<(&str, &str)> {
    let (applet, connection) = account.split_once('/')?;
    (is_applet_name(applet) && is_connection_name(connection)).then_some((applet, connection))
}

/// Removes every key kept for `applet`, found by account in the key store
/// itself, so a damaged or missing list leaves no key behind. Tries each,
/// reports the first failure.
pub fn delete_applet_keys(applet: &str, keys: &dyn KeyStore) -> Result<(), String> {
    let mut first = Ok(());
    for account in keys.accounts()? {
        let Some((owner, connection)) = account_names(&account) else {
            continue;
        };
        if owner != applet {
            continue;
        }
        if let Err(error) = keys.delete(owner, connection) {
            if first.is_ok() {
                first = Err(error);
            }
        }
    }
    first
}

/// Removes the keys of applets for which `is_here` is false: keys outlive
/// an uninstall, and a removal that failed halfway. Returns how many went;
/// tries each, reports the first failure.
pub fn delete_orphan_keys(
    keys: &dyn KeyStore,
    is_here: impl Fn(&str) -> bool,
) -> Result<usize, String> {
    let mut removed = 0;
    let mut first = Ok(());
    for account in keys.accounts()? {
        let Some((applet, connection)) = account_names(&account) else {
            continue;
        };
        if is_here(applet) {
            continue;
        }
        match keys.delete(applet, connection) {
            Ok(()) => removed += 1,
            Err(error) => {
                if first.is_ok() {
                    first = Err(error);
                }
            }
        }
    }
    first.map(|()| removed)
}

/// The launch sweep: removes the keys of applets no longer in `registry`.
/// When the list of applets does not read, nothing is removed, since a
/// damaged list would make every key look left behind.
pub fn sweep_orphan_keys(
    keys: &dyn KeyStore,
    registry: &crate::registry::Registry,
) -> Result<usize, String> {
    let names = registry
        .names()
        .map_err(|error| format!("no key was removed: {error}"))?;
    delete_orphan_keys(keys, |applet| names.iter().any(|name| name == applet))
}

/// What `connections.list()` answers: `[{name, host}]`, no key, no path.
pub fn list_json(list: &[Connection]) -> Value {
    Value::Array(
        list.iter()
            .map(|c| json!({"name": c.name, "host": c.base.host()}))
            .collect(),
    )
}

/// A page's checked outside request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideRequest {
    pub connection: String,
    pub method: String,
    /// Relative to the connection's base, without a leading `/`.
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub stream: bool,
    pub binary: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OutsideArgs {
    connection: String,
    method: String,
    path: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    body_base64: Option<String>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    binary: bool,
}

const OP: &str = "connections.request";

/// Checks `connections.request`'s arguments.
pub fn parse_request(args: Value) -> Result<OutsideRequest, String> {
    let a: OutsideArgs = calls::args(args)?;
    if !is_connection_name(&a.connection) {
        return Err(format!("{OP}: connection must be the name of a connection"));
    }
    let method = calls::plain_method(OP, &a.method)?;
    let path = a.path.strip_prefix('/').unwrap_or(&a.path).to_owned();
    let first = path.split(['/', '?']).next().unwrap_or_default();
    if path.is_empty()
        || path.starts_with('/')
        || first.contains(':')
        || !calls::is_plain_path(&path)
    {
        return Err(format!(
            "{OP}: path must be a plain relative API path, such as chat/completions"
        ));
    }
    let mut headers = Vec::new();
    for (name, value) in a.headers {
        let name = name.to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "authorization" | "proxy-authorization" | "cookie"
        ) || name.starts_with("x-zs-")
        {
            return Err(format!("{OP}: the header {name} is set by Zephium"));
        }
        if !PAGE_HEADERS.contains(&name.as_str()) {
            return Err(format!("{OP}: the header {name} is not allowed"));
        }
        if !calls::is_plain_value(&value) {
            return Err(format!("{OP}: the header {name} is not plain"));
        }
        headers.push((name, value));
    }
    let body = calls::request_body(OP, a.body, a.body_base64)?;
    Ok(OutsideRequest {
        connection: a.connection,
        method,
        path,
        headers,
        body,
        stream: a.stream,
        binary: a.binary,
    })
}

/// The request Zephium sends: the base's prefix and the path, the page's
/// headers, and the key as a bearer token.
pub fn outgoing(connection: &Connection, key: &Key, request: &OutsideRequest) -> Request {
    let mut headers = request.headers.clone();
    headers.push((
        "Authorization".to_owned(),
        format!("Bearer {}", key.expose()),
    ));
    Request {
        method: request.method.clone(),
        target: connection.base.target(&request.path),
        headers,
        body: request.body.clone(),
    }
}

/// Words for a network failure on an outside connection.
pub fn outside_error(error: &NetError) -> String {
    match error {
        NetError::Unreachable => "the connection's server cannot be reached",
        NetError::Tls => "a secure connection to the connection's server could not be made",
        NetError::TimedOut => "the connection's server took too long to answer",
        NetError::TooLarge => "the connection's server sent an answer larger than allowed",
        NetError::Malformed => "the connection's server sent an answer this Zephium cannot read",
        NetError::Broken => "the connection to the connection's server broke",
    }
    .to_owned()
}

/// Sends a request and reads its whole answer (at most 16 MB, in at most
/// five minutes): the same shape as `request`'s.
pub fn send(
    transport: &dyn Transport,
    connection: &Connection,
    key: &Key,
    request: &OutsideRequest,
) -> Result<Value, String> {
    send_counted(transport, connection, key, request).map(|(answer, _)| answer)
}

/// [`send`], with the tokens the answer's body says it used
/// ([`usage::tokens_in_body`]), when it says.
pub fn send_counted(
    transport: &dyn Transport,
    connection: &Connection,
    key: &Key,
    request: &OutsideRequest,
) -> Result<(Value, Option<u64>), String> {
    let limits = Limits {
        max_response_bytes: MAX_API_ANSWER,
        deadline: ANSWER_TIME,
    };
    let response = transport
        .send(
            connection.base.base(),
            &outgoing(connection, key, request),
            limits,
        )
        .map_err(|e| outside_error(&e))?;
    let tokens = usage::tokens_in_body(&response.body);
    let answer = calls::answer_json(
        response.status,
        &response.headers,
        response.body,
        request.binary,
        &ANSWER_HEADERS,
    );
    Ok((answer, tokens))
}

/// Opens a streamed request: its head is read, its body comes in parts.
/// `connected` gets the closer as soon as the socket is connected.
pub fn open(
    transport: &dyn Transport,
    connection: &Connection,
    key: &Key,
    request: &OutsideRequest,
    connected: &mut dyn FnMut(Closer),
) -> Result<Streaming, String> {
    let limits = Limits {
        max_response_bytes: MAX_STREAM_BYTES,
        deadline: STREAM_TIME,
    };
    transport
        .open(
            connection.base.base(),
            &outgoing(connection, key, request),
            limits,
            connected,
        )
        .map_err(|e| outside_error(&e))
}

/// What a streamed call settles with: `{status, headers, streamId}`.
pub fn stream_head_json(streaming: &Streaming, id: u64) -> Value {
    let mut shown = serde_json::Map::new();
    for name in ANSWER_HEADERS {
        if let Some(value) = streaming.header(name) {
            shown.insert(name.into(), Value::String(value.into()));
        }
    }
    json!({"status": streaming.status, "headers": shown, "streamId": id})
}

/// UTF-8 text cut at arbitrary byte boundaries: a character split between
/// two parts is held back until its end arrives.
#[derive(Debug, Default)]
pub struct TextParts {
    carry: Vec<u8>,
}

impl TextParts {
    /// The text of `bytes` after what was held back; `None` when the bytes
    /// are not UTF-8.
    pub fn push(&mut self, bytes: &[u8]) -> Option<String> {
        let mut all = std::mem::take(&mut self.carry);
        all.extend_from_slice(bytes);
        match std::str::from_utf8(&all) {
            Ok(text) => Some(text.to_owned()),
            Err(error) if error.error_len().is_none() => {
                let (text, rest) = all.split_at(error.valid_up_to());
                let text = std::str::from_utf8(text).ok()?.to_owned();
                self.carry = rest.to_vec();
                Some(text)
            }
            Err(_) => None,
        }
    }

    /// Whether the text ended on a whole character.
    pub fn is_whole(&self) -> bool {
        self.carry.is_empty()
    }
}

/// Words a stream ends with when it was cancelled.
pub const CANCELLED: &str = "the stream was cancelled";
/// Words a text stream ends with when its bytes are not UTF-8.
pub const NOT_TEXT: &str = "the stream is not text; ask with binary: true";

/// Reads a streamed body to its end and hands each event's detail to
/// `emit`: `{streamId, text, done: false}` (or `chunkBase64` with
/// `binary`) for each part, then `{streamId, done: true}`, or
/// `{streamId, done: true, error}` when it fails or is cancelled. At most
/// one event per `gap`: waiting lets parts gather.
pub fn pump(
    parts: &mut dyn Parts,
    id: u64,
    binary: bool,
    cancelled: &AtomicBool,
    gap: Duration,
    emit: &mut dyn FnMut(Value),
) {
    let mut text = TextParts::default();
    let mut last: Option<Instant> = None;
    let end = |error: Option<&str>| match error {
        Some(error) => json!({"streamId": id, "done": true, "error": error}),
        None => json!({"streamId": id, "done": true}),
    };
    loop {
        if let Some(last) = last {
            let wait = gap.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return emit(end(Some(CANCELLED)));
        }
        let part = parts.next_part(PART_BYTES);
        if cancelled.load(Ordering::Acquire) {
            return emit(end(Some(CANCELLED)));
        }
        match part {
            Ok(Some(bytes)) => {
                let detail = if binary {
                    json!({"streamId": id, "chunkBase64": STANDARD.encode(&bytes), "done": false})
                } else {
                    match text.push(&bytes) {
                        Some(t) if t.is_empty() => continue,
                        Some(t) => json!({"streamId": id, "text": t, "done": false}),
                        None => return emit(end(Some(NOT_TEXT))),
                    }
                };
                last = Some(Instant::now());
                emit(detail);
            }
            Ok(None) if !binary && !text.is_whole() => return emit(end(Some(NOT_TEXT))),
            Ok(None) => return emit(end(None)),
            Err(error) => return emit(end(Some(&outside_error(&error)))),
        }
    }
}

struct OpenStream {
    tab: String,
    generation: u64,
    applet: String,
    cancelled: Arc<AtomicBool>,
    closer: Option<Closer>,
}

impl OpenStream {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(closer) = &self.closer {
            closer.close();
        }
    }
}

/// The streams open now, by id, and which document of which tab each
/// belongs to. A stream ends when its page's document changes or its tab
/// closes.
#[derive(Default)]
pub struct Streams {
    next: u64,
    open: HashMap<u64, OpenStream>,
    /// Each open tab's present document generation.
    documents: HashMap<String, u64>,
}

impl Streams {
    /// Starts a stream for document `generation` of `tab` showing `applet`:
    /// only for the tab's present document, so a call that waited while its
    /// document went or its tab closed is refused.
    pub fn start(
        &mut self,
        tab: &str,
        generation: u64,
        applet: &str,
    ) -> Result<(u64, Arc<AtomicBool>), String> {
        if self.documents.get(tab) != Some(&generation) {
            return Err("the page has moved on".into());
        }
        if self.open.len() >= MAX_STREAMS {
            return Err("too many streams are open; try again shortly".into());
        }
        self.next += 1;
        let cancelled = Arc::new(AtomicBool::new(false));
        self.open.insert(
            self.next,
            OpenStream {
                tab: tab.to_owned(),
                generation,
                applet: applet.to_owned(),
                cancelled: cancelled.clone(),
                closer: None,
            },
        );
        Ok((self.next, cancelled))
    }

    /// Stream `id`'s connection can now be closed from outside; closed at
    /// once if the stream was cancelled meanwhile.
    pub fn connected(&mut self, id: u64, closer: Closer) {
        match self.open.get_mut(&id) {
            Some(open) => {
                open.closer = Some(closer);
                if open.cancelled.load(Ordering::Acquire) {
                    open.cancel();
                }
            }
            None => closer.close(),
        }
    }

    /// The page cancels its stream `id`; only its own.
    pub fn cancel(&mut self, id: u64, tab: &str, generation: u64, applet: &str) -> bool {
        match self.open.get(&id) {
            Some(open)
                if open.tab == tab && open.generation == generation && open.applet == applet =>
            {
                open.cancel();
                true
            }
            _ => false,
        }
    }

    /// Tab `tab` shows document `generation` now: its older documents'
    /// streams end. `None`: it closed, every stream of it ends and the tab
    /// is forgotten.
    pub fn document(&mut self, tab: &str, generation: Option<u64>) {
        let newest = generation.unwrap_or(u64::MAX);
        match generation {
            Some(generation) => {
                self.documents.insert(tab.to_owned(), generation);
            }
            None => {
                self.documents.remove(tab);
            }
        }
        for open in self.open.values() {
            if open.tab == tab && open.generation < newest {
                open.cancel();
            }
        }
    }

    /// Every stream of `applet` ends: it was removed.
    pub fn cancel_applet(&mut self, applet: &str) {
        for open in self.open.values() {
            if open.applet == applet {
                open.cancel();
            }
        }
    }

    /// Stream `id` ended.
    pub fn end(&mut self, id: u64) {
        self.open.remove(&id);
    }

    pub fn len(&self) -> usize {
        self.open.len()
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::net::Response;
    use std::sync::Mutex;

    /// Keys in memory, by account.
    #[derive(Default)]
    pub(crate) struct MemoryKeys {
        pub(crate) keys: Mutex<HashMap<String, String>>,
        pub(crate) fail_put: bool,
    }

    impl KeyStore for MemoryKeys {
        fn put(&self, applet: &str, connection: &str, key: &Key) -> Result<(), String> {
            if self.fail_put {
                return Err("the key could not be kept".into());
            }
            self.keys
                .lock()
                .unwrap()
                .insert(key_account(applet, connection), key.expose().to_owned());
            Ok(())
        }

        fn get(&self, applet: &str, connection: &str) -> Result<Option<Key>, String> {
            Ok(self
                .keys
                .lock()
                .unwrap()
                .get(&key_account(applet, connection))
                .map(|k| Key(k.clone())))
        }

        fn delete(&self, applet: &str, connection: &str) -> Result<(), String> {
            self.keys
                .lock()
                .unwrap()
                .remove(&key_account(applet, connection));
            Ok(())
        }

        fn accounts(&self) -> Result<Vec<String>, String> {
            Ok(self.keys.lock().unwrap().keys().cloned().collect())
        }
    }

    impl MemoryKeys {
        fn has(&self, account: &str) -> bool {
            self.keys.lock().unwrap().contains_key(account)
        }
    }

    /// An obviously fake key.
    pub(crate) const KEY: &str = "sk-test-not-a-real-key-0000";

    /// A transport that records the last request and gives one answer.
    pub(crate) struct Recorder {
        pub(crate) answer: Response,
        pub(crate) seen: Mutex<Vec<(String, Request, Limits)>>,
    }

    impl Recorder {
        pub(crate) fn new(status: u16, content_type: &str, body: &[u8]) -> Self {
            Self {
                answer: Response {
                    status,
                    headers: vec![
                        ("content-type".into(), content_type.into()),
                        ("set-cookie".into(), "a=b".into()),
                    ],
                    body: body.to_vec(),
                },
                seen: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn last(&self) -> (String, Request, Limits) {
            self.seen
                .lock()
                .unwrap()
                .last()
                .cloned()
                .expect("a request")
        }
    }

    impl Transport for Recorder {
        fn send(
            &self,
            base: &Base,
            request: &Request,
            limits: Limits,
        ) -> Result<Response, NetError> {
            self.seen
                .lock()
                .unwrap()
                .push((base.origin(), request.clone(), limits));
            Ok(self.answer.clone())
        }
    }

    fn openai() -> Connection {
        Connection {
            name: "openai".into(),
            base: OutsideBase::parse("https://api.openai.com/v1").unwrap(),
            caps: Caps::default(),
        }
    }

    fn request(args: Value) -> Result<OutsideRequest, String> {
        parse_request(args)
    }

    #[test]
    fn a_base_is_an_https_domain_and_a_plain_prefix() {
        let good = [
            (
                "https://api.openai.com/v1",
                "https://api.openai.com/v1",
                "api.openai.com",
            ),
            (
                "https://api.openai.com/v1/",
                "https://api.openai.com/v1",
                "api.openai.com",
            ),
            (
                "  https://OpenRouter.ai/api/v1  ",
                "https://openrouter.ai/api/v1",
                "openrouter.ai",
            ),
            (
                "https://llm.example.com:8443",
                "https://llm.example.com:8443",
                "llm.example.com:8443",
            ),
            (
                "https://llm.example.com/",
                "https://llm.example.com",
                "llm.example.com",
            ),
        ];
        for (text, want, host) in good {
            let base = OutsideBase::parse(text).unwrap();
            assert_eq!(
                (base.text().as_str(), base.host().as_str()),
                (want, host),
                "{text}"
            );
        }
        for bad in [
            "",
            "http://api.openai.com/v1",
            "ftp://api.openai.com",
            "https://1.2.3.4/v1",
            "https://[::1]/v1",
            "https://user:pw@api.openai.com/v1",
            "https://api.openai.com/v1?x=1",
            "https://api.openai.com/v1#x",
            "https://api.openai.com/v1/../admin",
            "https://api.openai.com/v1//x",
            "https://api.openai.com/v%31",
            "https://api.openai.com/v1;x",
            "api.openai.com/v1",
            &format!("https://a.example/{}", "x".repeat(MAX_BASE_BYTES)),
        ] {
            assert!(OutsideBase::parse(bad).is_err(), "{bad}");
        }
        let base = OutsideBase::parse("https://api.openai.com/v1").unwrap();
        assert_eq!(base.target("chat/completions"), "/v1/chat/completions");
        assert_eq!(base.target("/models"), "/v1/models");
        let bare = OutsideBase::parse("https://llm.example.com").unwrap();
        assert_eq!(bare.target("v1/models?x=1"), "/v1/models?x=1");
    }

    #[test]
    fn a_key_is_one_plain_line_and_never_printed() {
        assert_eq!(Key::parse(&format!(" {KEY}\n")).unwrap().expose(), KEY);
        for bad in [
            "",
            "   ",
            "two words",
            "tab\tkey",
            "ny\u{e4}ckel",
            &"k".repeat(MAX_KEY_BYTES + 1),
        ] {
            assert!(Key::parse(bad).is_err(), "{bad:?}");
        }
        let key = Key::parse(KEY).unwrap();
        assert_eq!(format!("{key:?}"), "Key(..)");
        assert!(!format!("{:?}", Some(key)).contains("sk-"));
    }

    #[test]
    fn connections_are_added_changed_and_removed_with_their_keys() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConnectionFile::new(dir.path());
        let keys = MemoryKeys::default();
        assert!(file.load().unwrap().is_empty());
        // A new one needs its key.
        assert_eq!(
            file.save_one("lara", &keys, "openai", "https://api.openai.com/v1", None),
            Err("a new connection needs its key".into())
        );
        let list = file
            .save_one(
                "lara",
                &keys,
                "openai",
                "https://api.openai.com/v1",
                Some(KEY),
            )
            .unwrap();
        assert_eq!(list, vec![openai()]);
        assert!(keys.has("lara/openai"));
        // The file holds the name and base, never the key, owner-only.
        let text = std::fs::read_to_string(dir.path().join(CONNECTIONS_FILE)).unwrap();
        assert!(text.contains("api.openai.com") && !text.contains("sk-test"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(CONNECTIONS_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Same server, no key: the key stays.
        file.save_one("lara", &keys, "openai", "https://api.openai.com/v2", None)
            .unwrap();
        assert_eq!(keys.get("lara", "openai").unwrap().unwrap().expose(), KEY);
        // Another server needs the key again.
        assert_eq!(
            file.save_one("lara", &keys, "openai", "https://evil.example/v1", None),
            Err("enter the key again when the server changes".into())
        );
        file.save_one(
            "lara",
            &keys,
            "openai",
            "https://evil.example/v1",
            Some("sk-test-other"),
        )
        .unwrap();
        assert_eq!(
            keys.get("lara", "openai").unwrap().unwrap().expose(),
            "sk-test-other"
        );
        // Bad names, bases and keys are refused before anything is kept.
        for (name, base, key) in [
            ("OpenAI", "https://api.openai.com/v1", KEY),
            ("a b", "https://api.openai.com/v1", KEY),
            ("x", "http://api.openai.com/v1", KEY),
            ("x", "https://api.openai.com/v1", "two words"),
        ] {
            assert!(
                file.save_one("lara", &keys, name, base, Some(key)).is_err(),
                "{name} {base}"
            );
        }
        assert!(!keys.has("lara/x"));
        // At most MAX_CONNECTIONS.
        for i in 1..MAX_CONNECTIONS {
            file.save_one(
                "lara",
                &keys,
                &format!("c{i}"),
                "https://a.example",
                Some(KEY),
            )
            .unwrap();
        }
        assert!(file
            .save_one("lara", &keys, "extra", "https://a.example", Some(KEY))
            .unwrap_err()
            .contains("at most 8"));
        assert!(!keys.has("lara/extra"));
        // Removing takes the key.
        let list = file.remove_one("lara", &keys, "openai").unwrap();
        assert_eq!(list.len(), MAX_CONNECTIONS - 1);
        assert!(!keys.has("lara/openai"));
        // Clearing takes every one and every key.
        let names = file.clear("lara", &keys).unwrap();
        assert_eq!(names.len(), MAX_CONNECTIONS - 1);
        assert!(keys.keys.lock().unwrap().is_empty());
        assert!(file.load().unwrap().is_empty());
    }

    #[test]
    fn a_removed_applet_s_folder_is_not_made_again_and_a_new_key_is_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let file = ConnectionFile::new(&gone);
        let keys = MemoryKeys::default();
        assert_eq!(
            file.save_one(
                "lara",
                &keys,
                "openai",
                "https://api.openai.com/v1",
                Some(KEY)
            ),
            Err("this applet is not added".into())
        );
        assert!(!gone.exists());
        assert!(!keys.has("lara/openai"));
        // A key that cannot be kept keeps nothing.
        let file = ConnectionFile::new(dir.path());
        let failing = MemoryKeys {
            fail_put: true,
            ..Default::default()
        };
        assert!(file
            .save_one(
                "lara",
                &failing,
                "openai",
                "https://api.openai.com/v1",
                Some(KEY)
            )
            .is_err());
        assert!(file.load().unwrap().is_empty());
    }

    #[test]
    fn an_unreadable_list_is_an_error_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONNECTIONS_FILE), b"{ no").unwrap();
        let file = ConnectionFile::new(dir.path());
        assert!(file.load().is_err());
        let keys = MemoryKeys::default();
        assert!(file
            .save_one(
                "lara",
                &keys,
                "openai",
                "https://api.openai.com/v1",
                Some(KEY)
            )
            .is_err());
        assert_eq!(
            std::fs::read(dir.path().join(CONNECTIONS_FILE)).unwrap(),
            b"{ no"
        );
    }

    #[test]
    fn caps_are_kept_beside_the_connection_with_defaults_and_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConnectionFile::new(dir.path());
        let keys = MemoryKeys::default();
        let base = "https://api.openai.com/v1";
        // A new one gets the defaults.
        let list = file
            .save_one("lara", &keys, "openai", base, Some(KEY))
            .unwrap();
        assert_eq!(list[0].caps, Caps::default());
        // The owner sets one; the other stays; 0 is no cap.
        let tokens_only = CapsChange {
            tokens: Some(0),
            requests: None,
        };
        let list = file
            .save_one_with_caps("lara", &keys, "openai", base, None, tokens_only)
            .unwrap();
        assert_eq!(
            list[0].caps,
            Caps {
                tokens: 0,
                requests: usage::DEFAULT_REQUEST_CAP
            }
        );
        // A plain save keeps them, and they read back after a relaunch.
        file.save_one("lara", &keys, "openai", base, None).unwrap();
        assert_eq!(
            ConnectionFile::new(dir.path()).load().unwrap()[0]
                .caps
                .tokens,
            0
        );
        let text = std::fs::read_to_string(dir.path().join(CONNECTIONS_FILE)).unwrap();
        assert!(text.contains("\"tokenCap\": 0") && text.contains("\"requestCap\": 2000"));
        // Too high is refused and nothing changes.
        let huge = CapsChange {
            tokens: None,
            requests: Some(usage::MAX_REQUEST_CAP + 1),
        };
        assert!(file
            .save_one_with_caps("lara", &keys, "openai", base, None, huge)
            .unwrap_err()
            .contains("request cap"));
        assert!(file
            .save_one_with_caps("lara", &keys, "new", base, Some(KEY), huge)
            .is_err());
        assert!(!keys.has("lara/new"));
        assert_eq!(
            file.load().unwrap()[0].caps.requests,
            usage::DEFAULT_REQUEST_CAP
        );
        // Settings sees the caps, never the key.
        let info = ConnectionInfo::from(&file.load().unwrap()[0]);
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            json!({"name": "openai", "base": base, "tokenCap": 0, "requestCap": 2000})
        );
    }

    #[test]
    fn a_file_kept_before_caps_reads_with_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(CONNECTIONS_FILE),
            br#"{"v":1,"connections":[{"name":"openai","base":"https://api.openai.com/v1"}]}"#,
        )
        .unwrap();
        let list = ConnectionFile::new(dir.path()).load().unwrap();
        assert_eq!(list, vec![openai()]);
    }

    #[test]
    fn a_file_a_later_build_wrote_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(CONNECTIONS_FILE),
            br#"{"v":1,"connections":[{"name":"openai","base":"https://api.openai.com/v1","somethingNew":true}]}"#,
        )
        .unwrap();
        let list = ConnectionFile::new(dir.path()).load().unwrap();
        assert_eq!(list, vec![openai()]);
    }

    #[test]
    fn a_whole_answer_s_tokens_come_from_its_usage_object() {
        let key = Key::parse(KEY).unwrap();
        let req = request(json!({
            "connection": "openai", "method": "POST", "path": "chat/completions", "body": "{}",
        }))
        .unwrap();
        let body = br#"{"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7,"total_tokens":12}}"#;
        let recorder = Recorder::new(200, "application/json", body);
        let (answer, tokens) = send_counted(&recorder, &openai(), &key, &req).unwrap();
        assert_eq!(tokens, Some(12));
        // The page gets the body as it came.
        assert_eq!(answer["body"], String::from_utf8_lossy(body).as_ref());
        // No usage object: no tokens.
        let recorder = Recorder::new(200, "application/json", br#"{"choices":[]}"#);
        assert_eq!(
            send_counted(&recorder, &openai(), &key, &req).unwrap().1,
            None
        );
    }

    #[test]
    fn the_page_lists_names_and_hosts_only() {
        let list = list_json(&[openai()]);
        assert_eq!(list, json!([{"name": "openai", "host": "api.openai.com"}]));
    }

    #[test]
    fn a_page_request_is_checked() {
        let good = request(json!({
            "connection": "openai", "method": "post", "path": "/chat/completions",
            "headers": {"Content-Type": "application/json", "OpenAI-Project": "p1"},
            "body": "{}", "stream": true,
        }))
        .unwrap();
        assert_eq!(
            good,
            OutsideRequest {
                connection: "openai".into(),
                method: "POST".into(),
                path: "chat/completions".into(),
                headers: vec![
                    ("content-type".into(), "application/json".into()),
                    ("openai-project".into(), "p1".into()),
                ],
                body: b"{}".to_vec(),
                stream: true,
                binary: false,
            }
        );
        let upload = request(json!({
            "connection": "openai", "method": "POST", "path": "audio/transcriptions",
            "bodyBase64": "AAEC", "binary": true,
        }))
        .unwrap();
        assert_eq!((upload.body, upload.binary), (vec![0, 1, 2], true));
        let refused = [
            (
                json!({"connection": "OpenAI", "method": "GET", "path": "models"}),
                "connection must be",
            ),
            (
                json!({"connection": "openai", "method": "CONNECT", "path": "models"}),
                "method must be",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "https://evil.example/x"}),
                "plain relative",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "//evil.example/x"}),
                "plain relative",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "../admin"}),
                "plain relative",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "a/%2e%2e/b"}),
                "plain relative",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "a b"}),
                "plain relative",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": ""}),
                "plain relative",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "evil.example:443/x"}),
                "plain relative",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "models", "headers": {"Authorization": "Bearer x"}}),
                "is set by Zephium",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "models", "headers": {"proxy-authorization": "x"}}),
                "is set by Zephium",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "models", "headers": {"Cookie": "a=b"}}),
                "is set by Zephium",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "models", "headers": {"x-zs-sig": "a"}}),
                "is set by Zephium",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "models", "headers": {"host": "evil.example"}}),
                "is not allowed",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "models", "headers": {"accept": "a\r\nx: y"}}),
                "is not plain",
            ),
            (
                json!({"connection": "openai", "method": "POST", "path": "models", "body": "a", "bodyBase64": "YQ=="}),
                "not both",
            ),
            (
                json!({"connection": "openai", "method": "POST", "path": "models", "bodyBase64": "***"}),
                "does not read",
            ),
            (
                json!({"connection": "openai", "method": "GET", "path": "models", "key": "x"}),
                "bad arguments",
            ),
        ];
        for (args, want) in refused {
            let error = request(args.clone()).unwrap_err();
            assert!(error.contains(want), "{args}: {error}");
        }
    }

    #[test]
    fn zephium_adds_the_key_and_the_page_never_sees_it() {
        let recorder = Recorder::new(200, "application/json", br#"{"ok":true}"#);
        let key = Key::parse(KEY).unwrap();
        let req = request(json!({
            "connection": "openai", "method": "POST", "path": "chat/completions",
            "headers": {"content-type": "application/json"}, "body": "{}",
        }))
        .unwrap();
        let answer = send(&recorder, &openai(), &key, &req).unwrap();
        assert_eq!(
            answer,
            json!({"status": 200, "headers": {"content-type": "application/json"}, "body": "{\"ok\":true}"})
        );
        assert!(!answer.to_string().contains("sk-test"));
        let (origin, sent, limits) = recorder.last();
        assert_eq!(origin, "https://api.openai.com");
        assert_eq!(sent.target, "/v1/chat/completions");
        assert_eq!(
            sent.headers,
            vec![
                ("content-type".to_owned(), "application/json".to_owned()),
                ("Authorization".to_owned(), format!("Bearer {KEY}")),
            ]
        );
        assert_eq!(limits.deadline, ANSWER_TIME);
        assert_eq!(limits.max_response_bytes, MAX_API_ANSWER);
        // A binary answer comes as base64.
        let recorder = Recorder::new(200, "audio/mpeg", &[0xff, 0xfb, 0x00]);
        let answer = send(&recorder, &openai(), &key, &req).unwrap();
        assert_eq!(answer["body"], "");
        assert_eq!(answer["bodyBase64"], "//sA");
    }

    #[test]
    fn network_failures_name_the_connection_s_server() {
        for error in [
            NetError::Unreachable,
            NetError::Tls,
            NetError::TimedOut,
            NetError::TooLarge,
            NetError::Malformed,
            NetError::Broken,
        ] {
            let words = outside_error(&error);
            assert!(words.contains("connection"), "{words}");
            assert!(
                !words.contains("applet") && !words.contains("Tailscale"),
                "{words}"
            );
        }
    }

    #[test]
    fn a_character_split_between_parts_waits_for_its_end() {
        let mut text = TextParts::default();
        let word = "smörgås".as_bytes();
        let (a, b) = word.split_at(3);
        assert_eq!(text.push(a).as_deref(), Some("sm"));
        assert!(!text.is_whole());
        assert_eq!(text.push(b).as_deref(), Some("örgås"));
        assert!(text.is_whole());
        assert_eq!(TextParts::default().push(&[0xff, b'a']), None);
    }

    /// Parts handed out one by one; an error at the end if given.
    struct Script(Vec<Result<Vec<u8>, NetError>>);

    impl Parts for Script {
        fn next_part(&mut self, _max: usize) -> Result<Option<Vec<u8>>, NetError> {
            if self.0.is_empty() {
                return Ok(None);
            }
            self.0.remove(0).map(Some)
        }
    }

    fn run(parts: Vec<Result<Vec<u8>, NetError>>, binary: bool, cancelled: bool) -> Vec<Value> {
        let mut events = Vec::new();
        let flag = AtomicBool::new(cancelled);
        pump(
            &mut Script(parts),
            7,
            binary,
            &flag,
            Duration::ZERO,
            &mut |v| events.push(v),
        );
        events
    }

    #[test]
    fn a_stream_comes_in_parts_then_ends() {
        let sse = "data: {\"x\":\"å\"}\n\n".as_bytes();
        let (a, b) = sse.split_at(13);
        assert_eq!(
            run(vec![Ok(a.to_vec()), Ok(b.to_vec())], false, false),
            vec![
                json!({"streamId": 7, "text": "data: {\"x\":\"", "done": false}),
                json!({"streamId": 7, "text": "å\"}\n\n", "done": false}),
                json!({"streamId": 7, "done": true}),
            ]
        );
        assert_eq!(
            run(vec![Ok(vec![0, 255])], true, false),
            vec![
                json!({"streamId": 7, "chunkBase64": "AP8=", "done": false}),
                json!({"streamId": 7, "done": true}),
            ]
        );
        assert_eq!(
            run(vec![Ok(vec![0xff])], false, false),
            vec![json!({"streamId": 7, "done": true, "error": NOT_TEXT})]
        );
        assert_eq!(
            run(vec![Ok(vec![0xc3])], false, false),
            vec![json!({"streamId": 7, "done": true, "error": NOT_TEXT})]
        );
        assert_eq!(
            run(
                vec![Ok(b"a".to_vec()), Err(NetError::TimedOut)],
                false,
                false
            ),
            vec![
                json!({"streamId": 7, "text": "a", "done": false}),
                json!({"streamId": 7, "done": true, "error": "the connection's server took too long to answer"}),
            ]
        );
        assert_eq!(
            run(vec![Ok(b"a".to_vec())], false, true),
            vec![json!({"streamId": 7, "done": true, "error": CANCELLED})]
        );
    }

    #[test]
    fn events_are_spaced_by_the_gap() {
        let mut times = Vec::new();
        let flag = AtomicBool::new(false);
        let parts = (0..4).map(|_| Ok(b"x".to_vec())).collect();
        let started = Instant::now();
        pump(
            &mut Script(parts),
            1,
            false,
            &flag,
            Duration::from_millis(20),
            &mut |_| {
                times.push(started.elapsed());
            },
        );
        assert_eq!(times.len(), 5);
        for pair in times.windows(2).take(3) {
            assert!(pair[1] - pair[0] >= Duration::from_millis(19), "{pair:?}");
        }
    }

    #[test]
    fn streams_are_bounded_and_end_with_their_document() {
        let mut streams = Streams::default();
        streams.document("t1", Some(1));
        streams.document("t2", Some(1));
        let (a, a_flag) = streams.start("t1", 1, "lara").unwrap();
        let (b, b_flag) = streams.start("t2", 1, "lara").unwrap();
        assert_ne!(a, b);
        // Only the page that opened a stream cancels it.
        assert!(!streams.cancel(a, "t2", 1, "lara"));
        assert!(!streams.cancel(a, "t1", 2, "lara"));
        assert!(!streams.cancel(a, "t1", 1, "other"));
        assert!(!a_flag.load(Ordering::Acquire));
        // A new document in t1 ends a's stream, not b's.
        streams.document("t1", Some(2));
        assert!(a_flag.load(Ordering::Acquire) && !b_flag.load(Ordering::Acquire));
        // A late start for the old document is refused.
        assert_eq!(
            streams.start("t1", 1, "lara").unwrap_err(),
            "the page has moved on"
        );
        // Closing t2 ends b.
        streams.document("t2", None);
        assert!(b_flag.load(Ordering::Acquire));
        assert!(streams.start("t2", 5, "lara").is_err());
        streams.end(a);
        streams.end(b);
        assert!(streams.is_empty());
        streams.document("t3", Some(1));
        let flags: Vec<_> = (0..MAX_STREAMS)
            .map(|_| streams.start("t3", 1, "lara").unwrap())
            .collect();
        assert_eq!(
            streams.start("t3", 1, "lara").unwrap_err(),
            "too many streams are open; try again shortly"
        );
        streams.cancel_applet("lara");
        assert!(flags.iter().all(|(_, f)| f.load(Ordering::Acquire)));
        assert!(streams.cancel(flags[0].0, "t3", 1, "lara"));
        assert_eq!(streams.len(), MAX_STREAMS);
    }
    #[test]
    fn clearing_a_damaged_list_still_removes_every_key_of_the_applet() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConnectionFile::new(dir.path());
        let keys = MemoryKeys::default();
        for (applet, name) in [
            ("lara", "openai"),
            ("lara", "local"),
            ("lara-two", "openai"),
        ] {
            keys.put(applet, name, &Key::parse(KEY).unwrap()).unwrap();
        }
        std::fs::write(dir.path().join(CONNECTIONS_FILE), b"{ no").unwrap();
        file.clear("lara", &keys).unwrap();
        assert!(!keys.has("lara/openai") && !keys.has("lara/local"));
        // Another applet's keys stay, even one whose name starts the same.
        assert!(keys.has("lara-two/openai"));
        assert!(!dir.path().join(CONNECTIONS_FILE).exists());
    }

    #[test]
    fn a_list_that_cannot_be_removed_is_an_error_and_its_keys_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConnectionFile::new(dir.path());
        let keys = MemoryKeys::default();
        file.save_one(
            "lara",
            &keys,
            "openai",
            "https://api.openai.com/v1",
            Some(KEY),
        )
        .unwrap();
        // A folder in the file's place cannot be removed as a file.
        std::fs::remove_file(dir.path().join(CONNECTIONS_FILE)).unwrap();
        std::fs::create_dir(dir.path().join(CONNECTIONS_FILE)).unwrap();
        assert!(file.clear("lara", &keys).is_err());
        assert!(!keys.has("lara/openai"));
    }

    #[test]
    fn a_removed_applet_s_keys_go_by_account_not_by_its_list() {
        let keys = MemoryKeys::default();
        for (applet, name) in [("lara", "openai"), ("lara", "zz"), ("lara-two", "openai")] {
            keys.put(applet, name, &Key::parse(KEY).unwrap()).unwrap();
        }
        delete_applet_keys("lara", &keys).unwrap();
        assert_eq!(keys.accounts().unwrap(), vec!["lara-two/openai".to_owned()]);
    }

    #[test]
    fn keys_of_applets_no_longer_here_are_removed() {
        let keys = MemoryKeys::default();
        for (applet, name) in [("lara", "openai"), ("gone", "openai"), ("gone", "b")] {
            keys.put(applet, name, &Key::parse(KEY).unwrap()).unwrap();
        }
        keys.keys
            .lock()
            .unwrap()
            .insert("not an account".into(), KEY.into());
        assert_eq!(delete_orphan_keys(&keys, |applet| applet == "lara"), Ok(2));
        let mut left = keys.accounts().unwrap();
        left.sort();
        assert_eq!(
            left,
            vec!["lara/openai".to_owned(), "not an account".to_owned()]
        );
    }

    #[test]
    fn the_launch_sweep_keeps_every_key_when_the_applet_list_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let registry = crate::registry::Registry::new(dir.path());
        let link = crate::link::tests::sample();
        registry.pair(&link, 1).unwrap();
        let keys = MemoryKeys::default();
        for applet in [link.name.as_str(), "gone"] {
            keys.put(applet, "openai", &Key::parse(KEY).unwrap())
                .unwrap();
        }
        assert_eq!(sweep_orphan_keys(&keys, &registry), Ok(1));
        assert!(keys.has(&key_account(&link.name, "openai")));
        assert!(!keys.has("gone/openai"));
        // A damaged list removes nothing.
        keys.put("gone", "openai", &Key::parse(KEY).unwrap())
            .unwrap();
        let list = dir
            .path()
            .join(crate::registry::APPLETS_DIR)
            .join("applets.json");
        std::fs::write(list, b"{ not json").unwrap();
        assert!(sweep_orphan_keys(&keys, &registry).is_err());
        assert_eq!(keys.accounts().unwrap().len(), 2);
    }

    #[test]
    fn a_tab_is_forgotten_when_it_closes_and_a_late_call_is_refused() {
        let mut streams = Streams::default();
        // A call from a tab with no document this host knows is refused.
        assert_eq!(
            streams.start("t1", 1, "lara").unwrap_err(),
            "the page has moved on"
        );
        streams.document("t1", Some(1));
        let (a, a_flag) = streams.start("t1", 1, "lara").unwrap();
        streams.document("t1", None);
        assert!(a_flag.load(Ordering::Acquire));
        assert!(streams.documents.is_empty());
        // A call that waited in the queue while the tab closed.
        assert_eq!(
            streams.start("t1", 1, "lara").unwrap_err(),
            "the page has moved on"
        );
        streams.end(a);
        assert!(streams.is_empty());
    }
}
