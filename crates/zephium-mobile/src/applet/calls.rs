//! What an applet's page may ask of the host, through the members
//! [`door_script`] adds to `window.appletHost` in the main frame of
//! `applet://<name>/` only:
//!
//! - `log.append({kind, payload, id?})` → `{order, id, device, seq, time}`
//!   once the entry is on disk; `log.since(order, limit?)` →
//!   `{entries, last, more}`, every entry kept here after that local order
//!   number (this device's and pulled ones);
//! - `blobs.put(bytes)` → `{hash, size}`; `blobs.get(hash)` → bytes or null;
//! - `kv.get(key)`, `kv.set(key, value)`, `kv.delete(key)`: small local values,
//!   never synced;
//! - `sync.status()` and `sync.now()`, and the DOM event `applet-sync`;
//! - `request({method, path, headers?, body?})` → `{status, headers, body}`,
//!   only to the applet's own server, only under `/api/`.
//!
//! Each call posts one JSON message `{id, doc, op, args}` to the page view's
//! [`DOOR_HANDLER`]; the host answers by running [`settle_script`], which
//! resolves or rejects the call's promise. `doc` is a random token each
//! document makes for itself: ids start at 1 in every document, so a late
//! reply meant for an earlier document of the same applet must not settle
//! a call of this one. Messages are untrusted: bounded,
//! parsed strictly, rate limited, and accepted only from the applet's own
//! main frame (checked natively).

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};

use super::link::AppletLink;
use super::net::{Limits, Request, Transport};
use super::store::{LocalEntry, Status, MAX_BLOB_BYTES};

/// The script message handler name of the applet door.
pub const DOOR_HANDLER: &str = "zephiumAppletDoor";
/// The page-world function a reply calls.
pub const SETTLE: &str = "__zephiumAppletSettle";
/// Where the door script leaves its members for the support script.
pub const DOOR_SLOT: &str = "__zephiumAppletDoor";
/// The DOM event fired on `window` when a sync round ends.
pub const SYNC_EVENT: &str = "applet-sync";

/// Longest message: a 32 MB blob as base64 and its envelope.
pub const MAX_MESSAGE_BYTES: usize = MAX_BLOB_BYTES / 3 * 4 + 64 * 1024;
/// Longest message of any other call.
pub const MAX_SMALL_MESSAGE_BYTES: usize = 14 * 1024 * 1024;
/// Payload bytes one `log.since` answers with, about.
pub const SINCE_BYTES: usize = 8 * 1024 * 1024;
/// `request` bounds.
pub const MAX_REQUEST_BODY: usize = 13 * 1024 * 1024;
pub const MAX_API_ANSWER: usize = 16 * 1024 * 1024;
const MAX_API_PATH: usize = 2048;
const API_TIME: std::time::Duration = std::time::Duration::from_secs(60);
/// Calls a page may make at once, and per second after that.
pub const BURST: f64 = 256.0;
pub const PER_SECOND: f64 = 128.0;

/// One call the page made.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Append {
        kind: String,
        payload: Value,
        id: Option<String>,
    },
    Since {
        after: i64,
        limit: usize,
    },
    BlobPut {
        bytes: Vec<u8>,
    },
    BlobGet {
        hash: String,
    },
    KvGet {
        key: String,
    },
    KvSet {
        key: String,
        value: Value,
    },
    KvDelete {
        key: String,
    },
    SyncStatus,
    SyncNow,
    Request(ApiRequest),
}

/// A request to the applet's own server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    id: u32,
    doc: String,
    op: String,
    #[serde(default)]
    args: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppendArgs {
    kind: String,
    payload: Value,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SinceArgs {
    #[serde(default)]
    after: i64,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DataArgs {
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HashArgs {
    hash: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyArgs {
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetArgs {
    key: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestArgs {
    method: String,
    path: String,
    #[serde(default)]
    headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
}

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    let value = if value.is_null() { json!({}) } else { value };
    serde_json::from_value(value).map_err(|e| format!("bad arguments: {e}"))
}

/// The headers a page may set on a request; any other is refused.
const API_HEADERS: [&str; 2] = ["content-type", "accept"];

/// Checks a page's request: a plain method, a path under `/api/` of plain
/// URL characters with no `..`, and only the allowed headers.
fn api_request(a: RequestArgs) -> Result<ApiRequest, String> {
    let method = a.method.to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "DELETE") {
        return Err("request: method must be GET, HEAD, POST, PUT or DELETE".into());
    }
    let path = a.path;
    let plain = path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/?%".contains(&b));
    // A server reads `%2e` as `.` and may read `%2f` or `%5c` as a
    // separator, so in the path (not the query) they could step out of /api/.
    let route = path
        .split('?')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let encoded_step = ["%2e", "%2f", "%5c"].iter().any(|e| route.contains(e));
    if !path.starts_with("/api/")
        || path.len() > MAX_API_PATH
        || !plain
        || encoded_step
        || path.contains("..")
        || path.contains("//")
    {
        return Err(
            "request: path must be a plain path under /api/ on the applet's own server".into(),
        );
    }
    let mut headers = Vec::new();
    for (name, value) in a.headers {
        let name = name.to_ascii_lowercase();
        if !API_HEADERS.contains(&name.as_str()) {
            return Err(format!("request: the header {name} is not allowed"));
        }
        if value.len() > 256 || !value.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            return Err(format!("request: the header {name} is not plain"));
        }
        headers.push((name, value));
    }
    let body = a.body.unwrap_or_default().into_bytes();
    if body.len() > MAX_REQUEST_BODY {
        return Err("request: the body is larger than 13 MB".into());
    }
    Ok(ApiRequest {
        method,
        path,
        headers,
        body,
    })
}

/// A message with no usable id: no promise can be answered, so it is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dropped;

/// The promise a reply settles: the document's own token and the call's id
/// in that document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallId {
    pub doc: String,
    pub id: u32,
}

/// A document token as the door script makes it: 32 lower-case hex digits.
fn is_doc_token(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Reads one message: its id and the call, or why the call is refused.
pub fn parse(text: &str) -> Result<(CallId, Result<Call, String>), Dropped> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(Dropped);
    }
    let envelope: Envelope = serde_json::from_str(text).map_err(|_| Dropped)?;
    if !is_doc_token(&envelope.doc) {
        return Err(Dropped);
    }
    let id = CallId {
        doc: envelope.doc,
        id: envelope.id,
    };
    if envelope.op != "blobs.put" && text.len() > MAX_SMALL_MESSAGE_BYTES {
        return Ok((id, Err("the call is too large".into())));
    }
    let call = (|| {
        Ok(match envelope.op.as_str() {
            "log.append" => {
                let a: AppendArgs = args(envelope.args)?;
                Call::Append {
                    kind: a.kind,
                    payload: a.payload,
                    id: a.id,
                }
            }
            "log.since" => {
                let a: SinceArgs = args(envelope.args)?;
                Call::Since {
                    after: a.after.max(0),
                    limit: a.limit.unwrap_or(200).clamp(1, 500),
                }
            }
            "blobs.put" => {
                let a: DataArgs = args(envelope.args)?;
                let bytes = STANDARD
                    .decode(a.data.as_bytes())
                    .map_err(|_| "blobs.put: the bytes do not read")?;
                if bytes.len() > MAX_BLOB_BYTES {
                    return Err("blobs.put: a blob may be at most 32 MB".to_owned());
                }
                Call::BlobPut { bytes }
            }
            "blobs.get" => Call::BlobGet {
                hash: args::<HashArgs>(envelope.args)?.hash,
            },
            "kv.get" => Call::KvGet {
                key: args::<KeyArgs>(envelope.args)?.key,
            },
            "kv.set" => {
                let a: SetArgs = args(envelope.args)?;
                Call::KvSet {
                    key: a.key,
                    value: a.value,
                }
            }
            "kv.delete" => Call::KvDelete {
                key: args::<KeyArgs>(envelope.args)?.key,
            },
            "sync.status" => {
                args::<NoArgs>(envelope.args)?;
                Call::SyncStatus
            }
            "sync.now" => {
                args::<NoArgs>(envelope.args)?;
                Call::SyncNow
            }
            "request" => Call::Request(api_request(args(envelope.args)?)?),
            _ => {
                return Err(format!(
                    "{} is not a host call",
                    envelope.op.chars().take(40).collect::<String>()
                ))
            }
        })
    })();
    Ok((id, call))
}

/// The script that settles call `call` in the page; a document other than
/// the one that made the call ignores it.
pub fn settle_script(call: &CallId, result: &Result<Value, String>) -> String {
    let (ok, value) = match result {
        Ok(value) => (true, value.to_string()),
        Err(error) => (false, Value::String(error.clone()).to_string()),
    };
    let (doc, id) = (Value::String(call.doc.clone()), call.id);
    format!("(() => {{ if (location.protocol === 'applet:' && typeof window.{SETTLE} === 'function') window.{SETTLE}({doc}, {id}, {ok}, {value}); }})(); void 0;")
}

/// The script that fires [`SYNC_EVENT`] with `detail` in the page.
pub fn sync_event_script(detail: &Value) -> String {
    let name = Value::String(SYNC_EVENT.into());
    format!("(() => {{ if (location.protocol === 'applet:') window.dispatchEvent(new CustomEvent({name}, {{ detail: {detail} }})); }})(); void 0;")
}

pub fn entry_json(e: &LocalEntry) -> Value {
    json!({
        "order": e.order, "id": e.entry.id, "device": e.entry.device, "seq": e.entry.seq,
        "time": e.entry.time, "kind": e.entry.kind, "payload": e.entry.payload,
        "mine": e.mine, "sent": e.sent,
    })
}

pub fn status_json(link: &AppletLink, status: &Status, syncing: bool) -> Value {
    json!({
        "name": link.name,
        "server": link.base.origin(),
        "pendingEntries": status.pending_entries,
        "refusedEntries": status.refused_entries,
        "pendingBlobs": status.pending_blobs,
        "lastSync": status.last_sync_ms,
        "lastError": status.last_error,
        "cursor": status.cursor,
        "syncing": syncing,
    })
}

pub fn blob_json(bytes: Option<&[u8]>) -> Value {
    bytes.map_or(Value::Null, |b| Value::String(STANDARD.encode(b)))
}

/// Sends a page's checked request to the applet's server. Redirects are
/// handed back as they are, never followed.
pub fn send_api(
    link: &AppletLink,
    transport: &dyn Transport,
    request: &ApiRequest,
) -> Result<Value, String> {
    let outgoing = Request {
        method: request.method.clone(),
        target: request.path.clone(),
        headers: request
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        body: request.body.clone(),
    };
    let limits = Limits {
        max_response_bytes: MAX_API_ANSWER,
        deadline: API_TIME,
    };
    let response = transport
        .send(&link.base, &outgoing, limits)
        .map_err(|e| e.to_string())?;
    let body = String::from_utf8(response.body.clone())
        .map_err(|_| "the server's answer is not text".to_owned())?;
    let mut headers = serde_json::Map::new();
    for name in ["content-type", "location", "content-disposition"] {
        if let Some(value) = response.header(name) {
            headers.insert(name.into(), Value::String(value.into()));
        }
    }
    Ok(json!({"status": response.status, "headers": headers, "body": body}))
}

/// A token bucket: [`BURST`] calls at once, [`PER_SECOND`] after.
#[derive(Debug, Clone)]
pub struct Bucket {
    tokens: f64,
    last: Option<f64>,
}

impl Default for Bucket {
    fn default() -> Self {
        Self {
            tokens: BURST,
            last: None,
        }
    }
}

impl Bucket {
    /// Whether a call at `now` seconds (any steady clock) may pass.
    pub fn allow(&mut self, now: f64) -> bool {
        if let Some(last) = self.last {
            self.tokens = (self.tokens + (now - last).max(0.0) * PER_SECOND).min(BURST);
        }
        self.last = Some(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Runs at document start in every main frame before the Pencil support
/// script, which takes these members into `window.appletHost`. Outside an
/// `applet:` document it does nothing; inside one the host still checks
/// every message's frame and origin.
pub fn door_script() -> String {
    format!(
        "(() => {{ try {{ \
if (location.protocol !== 'applet:' || window.top !== window) return; \
let port = null; try {{ port = window.webkit.messageHandlers.{DOOR_HANDLER} || null; }} catch (_) {{}} \
if (!port) return; \
const waiting = new Map(); let next = 1; \
const doc = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, '0')).join(''); \
const call = (op, args) => new Promise((resolve, reject) => {{ \
if (waiting.size >= 256) {{ reject(new Error('too many host calls are waiting')); return; }} \
const id = next; next = next >= 2147483647 ? 1 : next + 1; let text; \
try {{ text = JSON.stringify({{ id, doc, op, args: args === undefined ? {{}} : args }}); }} catch (e) {{ reject(e); return; }} \
waiting.set(id, {{ resolve, reject }}); \
try {{ port.postMessage(text); }} catch (e) {{ waiting.delete(id); reject(e); }} }}); \
Object.defineProperty(window, '{SETTLE}', {{ value: (from, id, ok, value) => {{ if (from !== doc) return; const w = waiting.get(id); if (!w) return; waiting.delete(id); \
if (ok) w.resolve(value); else w.reject(new Error(String(value))); }}, writable: false, enumerable: false, configurable: false }}); \
const b64 = (bytes) => {{ let s = ''; for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000)); return btoa(s); }}; \
const unb64 = (text) => {{ const s = atob(text); const out = new Uint8Array(s.length); for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i); return out; }}; \
const bytesOf = async (d) => {{ if (d instanceof Uint8Array) return d; if (d instanceof ArrayBuffer) return new Uint8Array(d); \
if (ArrayBuffer.isView(d)) return new Uint8Array(d.buffer, d.byteOffset, d.byteLength); \
if (typeof Blob !== 'undefined' && d instanceof Blob) return new Uint8Array(await d.arrayBuffer()); throw new TypeError('blobs.put takes bytes'); }}; \
const door = {{ \
log: Object.freeze({{ append: (entry) => call('log.append', entry), since: (order, limit) => call('log.since', {{ after: order || 0, limit: limit || 200 }}) }}), \
blobs: Object.freeze({{ put: async (data) => call('blobs.put', {{ data: b64(await bytesOf(data)) }}), \
get: async (hash) => {{ const r = await call('blobs.get', {{ hash }}); return r === null ? null : unb64(r); }} }}), \
kv: Object.freeze({{ get: (key) => call('kv.get', {{ key }}), set: (key, value) => call('kv.set', {{ key, value }}).then(() => undefined), \
delete: (key) => call('kv.delete', {{ key }}) }}), \
sync: Object.freeze({{ status: () => call('sync.status'), now: () => call('sync.now') }}), \
request: (r) => call('request', r) }}; \
Object.defineProperty(window, '{DOOR_SLOT}', {{ value: Object.freeze(door), writable: false, enumerable: false, configurable: true }}); \
}} catch (_) {{}} }})();"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(text: &str) -> Result<Call, String> {
        parse(text).expect("an id").1
    }

    const DOC: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn each_call_parses() {
        let cases: Vec<(&str, Call)> = vec![
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"log.append","args":{"kind":"note.text","payload":{"a":1}}}"#,
                Call::Append {
                    kind: "note.text".into(),
                    payload: json!({"a":1}),
                    id: None,
                },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":2,"op":"log.since","args":{"after":5}}"#,
                Call::Since {
                    after: 5,
                    limit: 200,
                },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":2,"op":"log.since","args":{"after":-5,"limit":9999}}"#,
                Call::Since {
                    after: 0,
                    limit: 500,
                },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":3,"op":"blobs.put","args":{"data":"aGk="}}"#,
                Call::BlobPut {
                    bytes: b"hi".to_vec(),
                },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":4,"op":"blobs.get","args":{"hash":"ab"}}"#,
                Call::BlobGet { hash: "ab".into() },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":5,"op":"kv.get","args":{"key":"k"}}"#,
                Call::KvGet { key: "k".into() },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":6,"op":"kv.set","args":{"key":"k","value":[1]}}"#,
                Call::KvSet {
                    key: "k".into(),
                    value: json!([1]),
                },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":7,"op":"kv.delete","args":{"key":"k"}}"#,
                Call::KvDelete { key: "k".into() },
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":8,"op":"sync.status","args":{}}"#,
                Call::SyncStatus,
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":9,"op":"sync.now"}"#,
                Call::SyncNow,
            ),
            (
                r#"{"doc":"0123456789abcdef0123456789abcdef","id":10,"op":"request","args":{"method":"post","path":"/api/pages","headers":{"Content-Type":"application/json"},"body":"{}"}}"#,
                Call::Request(ApiRequest {
                    method: "POST".into(),
                    path: "/api/pages".into(),
                    headers: vec![("content-type".into(), "application/json".into())],
                    body: b"{}".to_vec(),
                }),
            ),
        ];
        for (text, want) in cases {
            assert_eq!(call(text), Ok(want), "{text}");
        }
    }

    #[test]
    fn bad_calls_are_refused_with_their_id_and_shapeless_ones_dropped() {
        for text in [
            "",
            "null",
            "[]",
            r#"{"op":"sync.now"}"#,
            r#"{"id":1,"op":"sync.now"}"#,
            r#"{"id":1,"doc":"0123","op":"sync.now"}"#,
            r#"{"id":1,"doc":"0123456789ABCDEF0123456789ABCDEF","op":"sync.now"}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":-1,"op":"sync.now"}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"sync.now","x":1}"#,
        ] {
            assert_eq!(parse(text), Err(Dropped), "{text}");
        }
        let refused = [
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"navigate","args":{}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"log.append","args":{"kind":"a"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"log.append","args":{"kind":"a","payload":1,"time":5}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"sync.now","args":{"x":1}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"blobs.put","args":{"data":"***"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"https://evil.example/api/x"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/sync/push"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/../sync/push"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/%2e%2e/sync/push"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/%2E./sync/push"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/x%2F..%2fsync"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/x%5C%2E%2E%5Csync"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"//evil.example/api/"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/x y"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"CONNECT","path":"/api/x"}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/x","headers":{"x-zs-sig":"a"}}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/x","headers":{"cookie":"a"}}}"#,
            r#"{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"request","args":{"method":"GET","path":"/api/x","headers":{"accept":"a\r\nx: y"}}}"#,
        ];
        for text in refused {
            let (id, result) = parse(text).unwrap();
            assert_eq!(
                id,
                CallId {
                    doc: DOC.into(),
                    id: 1
                }
            );
            assert!(result.is_err(), "{text}");
        }
        let big = format!(
            r#"{{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"kv.set","args":{{"key":"k","value":"{}"}}}}"#,
            "x".repeat(MAX_SMALL_MESSAGE_BYTES)
        );
        assert_eq!(parse(&big).unwrap().1, Err("the call is too large".into()));
        assert_eq!(parse(&"x".repeat(MAX_MESSAGE_BYTES + 1)), Err(Dropped));
    }

    #[test]
    fn a_full_size_blob_fits_and_a_larger_one_is_refused() {
        let max = STANDARD.encode(vec![0u8; MAX_BLOB_BYTES]);
        let text = format!(
            r#"{{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"blobs.put","args":{{"data":"{max}"}}}}"#
        );
        assert!(text.len() <= MAX_MESSAGE_BYTES);
        assert!(matches!(call(&text), Ok(Call::BlobPut { .. })));
        let over = STANDARD.encode(vec![0u8; MAX_BLOB_BYTES + 3]);
        let text = format!(
            r#"{{"doc":"0123456789abcdef0123456789abcdef","id":1,"op":"blobs.put","args":{{"data":"{over}"}}}}"#
        );
        assert!(parse(&text).is_err() || call(&text).is_err());
    }

    #[test]
    fn replies_settle_only_in_an_applet_document() {
        let call = |id| CallId {
            doc: DOC.into(),
            id,
        };
        let ok = settle_script(&call(7), &Ok(json!({"a": "</script>"})));
        assert!(ok.contains("location.protocol === 'applet:'"));
        assert!(ok.contains(&format!(
            "__zephiumAppletSettle(\"{DOC}\", 7, true, {{\"a\":\"</script>\"}})"
        )));
        let err = settle_script(&call(8), &Err("no \"way\"".into()));
        assert!(err.contains("8, false, \"no \\\"way\\\"\")"));
        let event = sync_event_script(&json!({"pendingEntries": 0}));
        assert!(
            event.contains("new CustomEvent(\"applet-sync\", { detail: {\"pendingEntries\":0} })")
        );
    }

    #[test]
    fn the_door_script_is_for_applet_main_frames_only() {
        let script = door_script();
        assert!(script.starts_with(
            "(() => { try { if (location.protocol !== 'applet:' || window.top !== window) return;"
        ));
        for member in [
            "append:", "since:", "put:", "get:", "set:", "delete:", "status:", "now:", "request:",
        ] {
            assert!(script.contains(member), "{member}");
        }
        assert!(
            script.contains(DOOR_HANDLER) && script.contains(DOOR_SLOT) && script.contains(SETTLE)
        );
        // Each document makes its own token, sends it with every call, and
        // settles only replies that carry it back.
        assert!(
            script.contains("const doc = Array.from(crypto.getRandomValues(new Uint8Array(16))")
        );
        assert!(script.contains("JSON.stringify({ id, doc, op,"));
        assert!(script.contains("(from, id, ok, value) => { if (from !== doc) return;"));
    }

    #[test]
    fn a_request_path_cannot_step_out_of_api_by_encoding() {
        let path = |path: &str| {
            api_request(RequestArgs {
                method: "GET".into(),
                path: path.into(),
                headers: Default::default(),
                body: None,
            })
        };
        for bad in [
            "/api/%2e%2e/sync/push",
            "/api/%2E%2E/sync/push",
            "/api/.%2e/sync/push",
            "/api/a%2fb",
            "/api/a%5cb",
        ] {
            assert!(path(bad).is_err(), "{bad}");
        }
        for good in ["/api/pages?q=a%2Fb", "/api/pages/p%20one", "/api/v1.2/x"] {
            assert!(path(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn the_bucket_allows_a_burst_then_the_steady_rate() {
        let mut bucket = Bucket::default();
        let burst = (0..1000).filter(|_| bucket.allow(1.0)).count();
        assert_eq!(burst as f64, BURST);
        assert!(!bucket.allow(1.0));
        assert!(bucket.allow(1.0 + 1.0 / PER_SECOND));
        assert!(!bucket.allow(0.5));
    }

    #[test]
    fn a_request_reaches_only_the_applet_server_and_follows_no_redirect() {
        let server = crate::applet::fake_server::FakeServer::new();
        let link = crate::applet::link::tests::sample();
        let request = ApiRequest {
            method: "POST".into(),
            path: "/api/pages".into(),
            headers: vec![],
            body: b"{}".to_vec(),
        };
        let answer = send_api(&link, &server, &request).unwrap();
        assert_eq!(answer["status"], 200);
        assert!(answer["body"].as_str().unwrap().contains("pages"));
        assert_eq!(server.seen(), ["POST https://mac.tail1.ts.net/api/pages"]);
    }
}
