//! A small in-process server that answers as lara-server's CONTRACT.md and
//! lara-delat say: the applet's manifest and files, and the signed
//! `/sync/` endpoints with their 401 for anything unsigned or replayed. It
//! is the [`Transport`] the sync tests talk to, so they need no network,
//! and it can drop the network or serve a damaged file.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde_json::{json, Value};
use zephium_sync::auth;

use super::link::{AppletLink, Base};
use super::net::{Limits, NetError, Request, Response, Transport};
use super::wire::{self, Entry};
use super::{is_sha256_hex, sha256_hex};

#[derive(Default)]
struct State {
    devices: HashMap<String, [u8; 32]>,
    log: Vec<Entry>,
    blobs: HashMap<String, Vec<u8>>,
    nonces: HashSet<(String, String)>,
    files: Vec<(String, Vec<u8>)>,
    corrupt: HashSet<String>,
    /// A manifest version to give in place of the files' own.
    version: Option<String>,
    offline: bool,
    /// Requests seen, by target, for checks.
    seen: Vec<String>,
}

pub(crate) struct FakeServer {
    state: Mutex<State>,
    /// Epoch seconds the server's clock reads.
    now_s: i64,
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

fn text(status: u16, body: &str) -> Response {
    Response {
        status,
        headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
        body: body.as_bytes().to_vec(),
    }
}

impl FakeServer {
    /// A server that knows the device of `link::tests::sample()`.
    pub(crate) fn new() -> Self {
        let server = Self {
            state: Mutex::new(State::default()),
            now_s: 1_700_000_000,
        };
        server.add_device(&crate::applet::link::tests::sample());
        server
    }

    pub(crate) fn now_s(&self) -> i64 {
        self.now_s
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub(crate) fn add_device(&self, link: &AppletLink) {
        self.state()
            .devices
            .insert(link.device.clone(), *link.secret.bytes());
    }

    pub(crate) fn revoke(&self, device: &str) {
        self.state().devices.remove(device);
    }

    pub(crate) fn set_applet(&self, files: &[(&str, &[u8])]) {
        let mut state = self.state();
        state.files = files
            .iter()
            .map(|(p, b)| ((*p).to_owned(), b.to_vec()))
            .collect();
        state.corrupt.clear();
    }

    pub(crate) fn set_version(&self, version: Option<&str>) {
        self.state().version = version.map(str::to_owned);
    }

    /// Forgets the log, as a server whose log was replaced.
    pub(crate) fn replace_log(&self, log: Vec<Entry>) {
        self.state().log = log;
    }

    pub(crate) fn corrupt_file(&self, path: &str) {
        self.state().corrupt.insert(path.to_owned());
    }

    pub(crate) fn set_offline(&self, offline: bool) {
        self.state().offline = offline;
    }

    pub(crate) fn log(&self) -> Vec<Entry> {
        self.state().log.clone()
    }

    pub(crate) fn seen(&self) -> Vec<String> {
        self.state().seen.clone()
    }

    fn manifest(state: &State) -> Value {
        let files: Vec<Value> = state
            .files
            .iter()
            .map(|(path, bytes)| json!({"path": path, "sha256": sha256_hex(bytes), "size": bytes.len(), "type": content_type(path)}))
            .collect();
        let hashed = sha256_hex(json!(files).to_string().as_bytes());
        let version = state.version.as_deref().unwrap_or(&hashed[..16]);
        json!({"v": 1, "name": "lara", "version": version, "entry": "index.html", "files": files})
    }

    fn reply(
        &self,
        secret: &[u8; 32],
        device: &str,
        target: &str,
        status: u16,
        body: Vec<u8>,
    ) -> Response {
        let nonce = auth::new_id().unwrap();
        let sig = auth::sign(
            secret,
            auth::REPLY_METHOD,
            target,
            self.now_s,
            &nonce,
            &body,
        );
        Response {
            status,
            headers: vec![
                ("x-zs-device".into(), device.into()),
                ("x-zs-ts".into(), self.now_s.to_string()),
                ("x-zs-nonce".into(), nonce),
                ("x-zs-sig".into(), sig),
                ("content-type".into(), "application/json".into()),
            ],
            body,
        }
    }

    fn sync(&self, request: &Request) -> Result<Response, NetError> {
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let (device, ts, nonce, sig) = (
            header("x-zs-device"),
            header("x-zs-ts"),
            header("x-zs-nonce"),
            header("x-zs-sig"),
        );
        let mut state = self.state();
        let unauthorised = text(401, "refused: an unknown or revoked device, a bad signature, a bad nonce, or a timestamp not within 120 seconds of this server's clock");
        let Some(secret) = state.devices.get(&device).copied() else {
            return Ok(unauthorised);
        };
        let Ok(ts) = ts.parse::<i64>() else {
            return Ok(unauthorised);
        };
        if !auth::verify(
            &secret,
            &request.method,
            &request.target,
            ts,
            &nonce,
            &request.body,
            &sig,
        ) || !auth::timestamp_fresh(ts, self.now_s)
        {
            return Ok(unauthorised);
        }
        if !state.nonces.insert((device.clone(), nonce)) {
            return Ok(self.reply(
                &secret,
                &device,
                &request.target,
                401,
                b"this nonce was used already: a replay is refused\n".to_vec(),
            ));
        }
        let path = request
            .target
            .split('?')
            .next()
            .unwrap_or_default()
            .to_owned();
        let bad = |message: &str| {
            self.reply(
                &secret,
                &device,
                &request.target,
                400,
                format!("{message}\n").into_bytes(),
            )
        };
        let json_reply = |value: Value| {
            self.reply(
                &secret,
                &device,
                &request.target,
                200,
                value.to_string().into_bytes(),
            )
        };
        match (request.method.as_str(), path.as_str()) {
            ("POST", "/sync/push") => {
                let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
                    return Ok(bad("the body is not JSON"));
                };
                if body["v"] != 1 || body["applet"] != "lara" || body["device"] != device.as_str() {
                    return Ok(bad("the push body does not read"));
                }
                let Ok(entries) = serde_json::from_value::<Vec<Entry>>(body["entries"].clone())
                else {
                    return Ok(bad("entries do not read"));
                };
                for e in &entries {
                    if wire::check_entry(e).is_err() || e.device != device {
                        return Ok(bad("an entry does not read"));
                    }
                    // As lara-server checks a kind it knows.
                    if e.kind == "note.text" && e.payload.get("region").is_none() {
                        return Ok(bad(&format!("entry {}: note.text lacks region", e.id)));
                    }
                }
                let mut have = Vec::new();
                for e in entries {
                    if !state.log.iter().any(|held| held.id == e.id) {
                        state.log.push(e.clone());
                    }
                    have.push(e.id);
                }
                Ok(json_reply(json!({"v": 1, "have": have})))
            }
            ("GET", "/sync/pull") => {
                let query: HashMap<String, String> = url::form_urlencoded::parse(
                    request
                        .target
                        .split_once('?')
                        .map_or("", |(_, q)| q)
                        .as_bytes(),
                )
                .into_owned()
                .collect();
                if query.get("applet").map(String::as_str) != Some("lara")
                    || query.get("device") != Some(&device)
                {
                    return Ok(bad("the pull query does not read"));
                }
                let after = query.get("after").cloned().unwrap_or_default();
                let position = if after.is_empty() {
                    0
                } else if let Some(n) = after
                    .strip_prefix("1.")
                    .and_then(|n| n.parse::<usize>().ok())
                {
                    n
                } else {
                    return Ok(bad("the cursor does not read"));
                };
                if position > state.log.len() {
                    return Ok(bad("the cursor is past the end of this log"));
                }
                let limit: usize = query
                    .get("limit")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(500)
                    .min(500);
                let mut entries = Vec::new();
                let mut last = position;
                for (index, e) in state.log.iter().enumerate().skip(position) {
                    if entries.len() == limit {
                        break;
                    }
                    last = index + 1;
                    if e.device != device {
                        entries.push(e.clone());
                    }
                }
                let more = last < state.log.len();
                Ok(json_reply(
                    json!({"v": 1, "entries": entries, "cursor": format!("1.{last}"), "more": more}),
                ))
            }
            ("POST", "/sync/blobs/missing") => {
                let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
                    return Ok(bad("the body is not JSON"));
                };
                let hashes: Vec<String> =
                    serde_json::from_value(body["hashes"].clone()).unwrap_or_default();
                let missing: Vec<String> = hashes
                    .into_iter()
                    .filter(|h| !state.blobs.contains_key(h))
                    .collect();
                Ok(json_reply(json!({"v": 1, "missing": missing})))
            }
            (method, blob) if blob.starts_with("/sync/blob/") => {
                let hash = &blob["/sync/blob/".len()..];
                if !is_sha256_hex(hash) {
                    return Ok(bad("the name must be 64 lower-case hex digits"));
                }
                match method {
                    "PUT" => {
                        if sha256_hex(&request.body) != hash {
                            return Ok(bad("the bytes do not match the hash"));
                        }
                        let had = state
                            .blobs
                            .insert(hash.to_owned(), request.body.clone())
                            .is_some();
                        Ok(json_reply(json!({"v": 1, "hash": hash, "stored": !had})))
                    }
                    "GET" => match state.blobs.get(hash).cloned() {
                        Some(bytes) => {
                            Ok(self.reply(&secret, &device, &request.target, 200, bytes))
                        }
                        None => Ok(self.reply(
                            &secret,
                            &device,
                            &request.target,
                            404,
                            b"no such blob\n".to_vec(),
                        )),
                    },
                    _ => Ok(self.reply(
                        &secret,
                        &device,
                        &request.target,
                        405,
                        b"GET or PUT only\n".to_vec(),
                    )),
                }
            }
            _ => Ok(self.reply(
                &secret,
                &device,
                &request.target,
                404,
                b"not found\n".to_vec(),
            )),
        }
    }
}

impl Transport for FakeServer {
    fn send(&self, base: &Base, request: &Request, limits: Limits) -> Result<Response, NetError> {
        {
            let mut state = self.state();
            if state.offline {
                return Err(NetError::Unreachable);
            }
            state.seen.push(format!(
                "{} {}{}",
                request.method,
                base.origin(),
                request.target
            ));
        }
        let response = if request.target.starts_with("/sync/") {
            self.sync(request)?
        } else if request.target == "/applet/manifest.json" {
            let state = self.state();
            Response {
                status: 200,
                headers: Vec::new(),
                body: Self::manifest(&state).to_string().into_bytes(),
            }
        } else if let Some(path) = request.target.strip_prefix("/applet/files/") {
            let state = self.state();
            match state.files.iter().find(|(p, _)| p == path) {
                Some((p, bytes)) => {
                    let mut bytes = bytes.clone();
                    if state.corrupt.contains(p) {
                        bytes.push(b'!');
                        bytes.remove(0);
                    }
                    Response {
                        status: 200,
                        headers: Vec::new(),
                        body: bytes,
                    }
                }
                None => text(404, "not found"),
            }
        } else if let Some(api) = request.target.strip_prefix("/api/") {
            let body = json!({"path": api, "method": request.method, "body": String::from_utf8_lossy(&request.body)});
            Response {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: body.to_string().into_bytes(),
            }
        } else {
            text(404, "not found")
        };
        if response.body.len() > limits.max_response_bytes {
            return Err(NetError::TooLarge);
        }
        Ok(response)
    }
}
