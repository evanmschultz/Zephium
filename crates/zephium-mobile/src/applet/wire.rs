//! The sync messages, as lara-delat's `entry.ts` and `sign.ts` define them
//! (JSON version 1), and the signatures every `/sync/` request and reply
//! carries: zephium-sync's HMAC scheme, keyed by the 32 secret bytes, over
//! `METHOD \n target \n ts \n nonce \n hex(sha256(body))`, with the reply
//! signed by the server under the method word `REPLY` and the request's
//! target.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zephium_sync::auth;

use super::link::AppletLink;
use super::net::{Request, Response};
use super::store::MAX_PAYLOAD_BYTES;

/// Most entries one push carries and one pull answers; lara-delat's limits.
pub const MAX_PUSH_ENTRIES: usize = 500;
pub const MAX_PULL_LIMIT: usize = 500;
/// Most hashes one missing-blobs call names.
pub const MAX_HASHES: usize = 1000;
/// Longest cursor text kept.
pub const MAX_CURSOR_CHARS: usize = 256;

/// One change-log entry, in the key order lara-delat writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub device: String,
    pub seq: u64,
    pub time: u64,
    pub kind: String,
    pub payload: Value,
}

/// A lower-case uuid.
pub fn is_uuid(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// 1 to 64 of A-Z, a-z, 0-9, `_` and `-`.
pub fn is_device_id(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 1 to 64 of a-z, 0-9, `.`, `_` and `-`, starting with a letter.
pub fn is_kind(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && text.len() <= 64
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// A cursor the host keeps: opaque, short, printable, no spaces.
pub fn is_cursor_text(text: &str) -> bool {
    text.len() <= MAX_CURSOR_CHARS && text.bytes().all(|b| b.is_ascii_graphic())
}

/// A new random lower-case uuid (version 4).
pub fn new_uuid() -> String {
    let mut bytes = auth::random_bytes::<16>().unwrap_or_else(|_| {
        // The system random source failing is not survivable for ids; a
        // time-based fallback keeps ids unique on this device.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        now.to_le_bytes()
    });
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = super::hex(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Checks an entry as lara-delat's `validateEntry` does.
pub fn check_entry(entry: &Entry) -> Result<(), String> {
    if !is_uuid(&entry.id) {
        return Err("an entry id is not a lower-case uuid".into());
    }
    if !is_device_id(&entry.device) {
        return Err("an entry's device is not a device id".into());
    }
    const SAFE: u64 = (1 << 53) - 1;
    if entry.seq < 1 || entry.seq > SAFE || entry.time > SAFE {
        return Err("an entry's seq or time is out of range".into());
    }
    if !is_kind(&entry.kind) {
        return Err("an entry's kind is not a kind".into());
    }
    let size = serde_json::to_string(&entry.payload).map_or(usize::MAX, |t| t.len());
    if size > MAX_PAYLOAD_BYTES {
        return Err("an entry's payload is larger than 256 KB".into());
    }
    Ok(())
}

#[derive(Serialize)]
struct PushBody<'a> {
    v: u32,
    applet: &'a str,
    device: &'a str,
    entries: &'a [Entry],
}

pub fn push_body(link: &AppletLink, entries: &[Entry]) -> Vec<u8> {
    serde_json::to_vec(&PushBody {
        v: 1,
        applet: &link.name,
        device: &link.device,
        entries,
    })
    .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PushReply {
    v: u32,
    have: Vec<String>,
}

/// The ids a push answer says the server holds.
pub fn read_push_reply(body: &[u8]) -> Result<Vec<String>, String> {
    let reply: PushReply =
        serde_json::from_slice(body).map_err(|_| "the push answer does not read")?;
    if reply.v != 1 || !reply.have.iter().all(|id| is_uuid(id)) {
        return Err("the push answer does not read".into());
    }
    Ok(reply.have)
}

/// `/sync/pull?applet=..&device=..&after=..&limit=..`, as sent and signed.
pub fn pull_target(link: &AppletLink, after: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("applet", &link.name)
        .append_pair("device", &link.device)
        .append_pair("after", after)
        .append_pair("limit", &MAX_PULL_LIMIT.to_string());
    format!("/sync/pull?{}", query.finish())
}

/// One pull answer.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullReply {
    pub v: u32,
    pub entries: Vec<Entry>,
    pub cursor: String,
    pub more: bool,
}

pub fn read_pull_reply(body: &[u8]) -> Result<PullReply, String> {
    let reply: PullReply =
        serde_json::from_slice(body).map_err(|_| "the pull answer does not read")?;
    if reply.v != 1 || !is_cursor_text(&reply.cursor) || reply.entries.len() > MAX_PULL_LIMIT {
        return Err("the pull answer does not read".into());
    }
    for entry in &reply.entries {
        check_entry(entry)?;
    }
    Ok(reply)
}

pub fn missing_body(hashes: &[String]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "v": 1, "hashes": hashes })).unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MissingReply {
    v: u32,
    missing: Vec<String>,
}

pub fn read_missing_reply(body: &[u8]) -> Result<Vec<String>, String> {
    let reply: MissingReply =
        serde_json::from_slice(body).map_err(|_| "the missing-blobs answer does not read")?;
    if reply.v != 1 || !reply.missing.iter().all(|h| super::is_sha256_hex(h)) {
        return Err("the missing-blobs answer does not read".into());
    }
    Ok(reply.missing)
}

#[derive(Deserialize)]
struct BlobReply {
    v: u32,
    hash: String,
}

/// Whether a blob upload's answer names the blob sent.
pub fn read_blob_reply(body: &[u8], hash: &str) -> Result<(), String> {
    let reply: BlobReply =
        serde_json::from_slice(body).map_err(|_| "the blob answer does not read")?;
    if reply.v != 1 || reply.hash != hash {
        return Err("the blob answer names another blob".into());
    }
    Ok(())
}

/// The four signature headers of a request to `target` with `body`, for
/// `link`'s device at `now_s`: device, time, nonce, and the HMAC over
/// `METHOD \n target \n ts \n nonce \n hex(sha256(body))`.
pub fn sign_headers(
    link: &AppletLink,
    method: &str,
    target: &str,
    body: &[u8],
    now_s: i64,
    nonce: &str,
) -> Vec<(String, String)> {
    let sig = auth::sign(link.secret.bytes(), method, target, now_s, nonce, body);
    vec![
        (auth::HEADER_DEVICE.to_owned(), link.device.clone()),
        (auth::HEADER_TS.to_owned(), now_s.to_string()),
        (auth::HEADER_NONCE.to_owned(), nonce.to_owned()),
        (auth::HEADER_SIG.to_owned(), sig),
    ]
}

/// A request to `target`, signed for `link`'s device at `now_s`.
pub fn signed_request(
    link: &AppletLink,
    method: &str,
    target: String,
    body: Vec<u8>,
    now_s: i64,
    nonce: &str,
) -> Request {
    let mut headers = sign_headers(link, method, &target, &body, now_s, nonce);
    if !body.is_empty() {
        let kind = if target.starts_with("/sync/blob/") {
            "application/octet-stream"
        } else {
            "application/json"
        };
        headers.push(("Content-Type".to_owned(), kind.to_owned()));
    }
    Request {
        method: method.to_owned(),
        target,
        headers,
        body,
    }
}

/// How the server answered a signed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// A reply signed by the server for this request.
    Signed { status: u16, body: Vec<u8> },
    /// An unsigned 401: the server did not accept the request (an unknown or
    /// revoked device, a clock off by more than two minutes, a bad
    /// signature). Nothing it carried counts as sent.
    NotAccepted,
    /// Any other unsigned answer, or a signature that does not verify.
    Unsigned { status: u16 },
}

/// Reads an answer to a request to `target`: its signature must verify
/// under the device secret, name this device, and be fresh.
pub fn read_answer(link: &AppletLink, target: &str, response: &Response, now_s: i64) -> Answer {
    let signed = (|| {
        let device = response.header(auth::HEADER_DEVICE)?;
        let ts_text = response.header(auth::HEADER_TS)?;
        let nonce = response.header(auth::HEADER_NONCE)?;
        let sig = response.header(auth::HEADER_SIG)?;
        if device != link.device
            || ts_text.is_empty()
            || ts_text.len() > 12
            || !ts_text.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let ts: i64 = ts_text.parse().ok()?;
        let nonce_ok = (8..=128).contains(&nonce.len())
            && nonce
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        (nonce_ok
            && auth::timestamp_fresh(ts, now_s)
            && auth::verify(
                link.secret.bytes(),
                auth::REPLY_METHOD,
                target,
                ts,
                nonce,
                &response.body,
                sig,
            ))
        .then_some(())
    })();
    match (signed, response.status) {
        (Some(()), status) => Answer::Signed {
            status,
            body: response.body.clone(),
        },
        (None, 401) => Answer::NotAccepted,
        (None, status) => Answer::Unsigned { status },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::applet::link::tests::sample;
    use serde_json::json;

    pub(crate) fn entry(seq: u64) -> Entry {
        Entry {
            id: new_uuid(),
            device: "AAECAwQFBgcICQoLDA0ODw".into(),
            seq,
            time: 1_700_000_000_000,
            kind: "stroke.add".into(),
            payload: json!({"v": 1, "page": "p1"}),
        }
    }

    #[test]
    fn uuids_are_random_lower_case_version_four() {
        let a = new_uuid();
        assert!(is_uuid(&a));
        assert_ne!(a, new_uuid());
        assert_eq!(&a[14..15], "4");
        assert!(matches!(&a[19..20], "8" | "9" | "a" | "b"));
        for bad in [
            "",
            "0F8FAD5B-D9CB-469F-A165-70867728950E",
            "0f8fad5bd9cb469fa16570867728950e",
            "0f8fad5b-d9cb-469f-a165-70867728950",
        ] {
            assert!(!is_uuid(bad), "{bad}");
        }
    }

    #[test]
    fn a_push_body_is_lara_shaped() {
        let link = sample();
        let e = entry(1);
        let body: Value =
            serde_json::from_slice(&push_body(&link, std::slice::from_ref(&e))).unwrap();
        assert_eq!(body["v"], 1);
        assert_eq!(body["applet"], "lara");
        assert_eq!(body["device"], link.device);
        assert_eq!(body["entries"][0]["id"], e.id);
        let keys: Vec<&String> = body["entries"][0].as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 6);
    }

    #[test]
    fn pull_targets_carry_the_cursor() {
        let link = sample();
        assert_eq!(
            pull_target(&link, "1.42"),
            format!(
                "/sync/pull?applet=lara&device={}&after=1.42&limit=500",
                link.device
            )
        );
        assert!(pull_target(&link, "").contains("&after=&"));
    }

    #[test]
    fn answers_are_read_strictly() {
        let id = new_uuid();
        assert_eq!(
            read_push_reply(format!(r#"{{"v":1,"have":["{id}"]}}"#).as_bytes()).unwrap(),
            [id]
        );
        assert!(read_push_reply(br#"{"v":1,"have":["x"]}"#).is_err());
        assert!(read_push_reply(br#"{"v":2,"have":[]}"#).is_err());
        let good = json!({"v": 1, "entries": [entry(3)], "cursor": "1.9", "more": false});
        assert_eq!(
            read_pull_reply(good.to_string().as_bytes()).unwrap().cursor,
            "1.9"
        );
        let mut bad_entry = good.clone();
        bad_entry["entries"][0]["kind"] = json!("Bad");
        let mut extra = good.clone();
        extra["entries"][0]["x"] = json!(1);
        let mut zero_seq = good.clone();
        zero_seq["entries"][0]["seq"] = json!(0);
        let mut bad_cursor = good.clone();
        bad_cursor["cursor"] = json!("a b");
        for value in [bad_entry, extra, zero_seq, bad_cursor, json!({"v":1})] {
            assert!(
                read_pull_reply(value.to_string().as_bytes()).is_err(),
                "{value}"
            );
        }
        let hash = crate::applet::sha256_hex(b"x");
        assert_eq!(
            read_missing_reply(format!(r#"{{"v":1,"missing":["{hash}"]}}"#).as_bytes()).unwrap(),
            std::slice::from_ref(&hash)
        );
        assert!(read_missing_reply(br#"{"v":1,"missing":["X"]}"#).is_err());
        assert!(read_blob_reply(
            format!(r#"{{"v":1,"hash":"{hash}","stored":true}}"#).as_bytes(),
            &hash
        )
        .is_ok());
        assert!(read_blob_reply(br#"{"v":1,"hash":"other","stored":true}"#, &hash).is_err());
    }

    fn reply(
        link: &AppletLink,
        target: &str,
        status: u16,
        body: &[u8],
        ts: i64,
        device: &str,
    ) -> Response {
        let nonce = "nonce-0123456789";
        let sig = auth::sign(
            link.secret.bytes(),
            auth::REPLY_METHOD,
            target,
            ts,
            nonce,
            body,
        );
        Response {
            status,
            headers: vec![
                ("x-zs-device".into(), device.into()),
                ("x-zs-ts".into(), ts.to_string()),
                ("x-zs-nonce".into(), nonce.into()),
                ("x-zs-sig".into(), sig),
            ],
            body: body.to_vec(),
        }
    }

    #[test]
    fn only_a_fresh_reply_signed_for_this_request_counts() {
        let link = sample();
        let now = 1_700_000_000;
        let good = reply(&link, "/sync/push", 200, b"{}", now, &link.device);
        assert_eq!(
            read_answer(&link, "/sync/push", &good, now),
            Answer::Signed {
                status: 200,
                body: b"{}".to_vec()
            }
        );
        assert_eq!(
            read_answer(&link, "/sync/pull", &good, now),
            Answer::Unsigned { status: 200 }
        );
        assert_eq!(
            read_answer(&link, "/sync/push", &good, now + 121),
            Answer::Unsigned { status: 200 }
        );
        let other_device = reply(&link, "/sync/push", 200, b"{}", now, "someone");
        assert_eq!(
            read_answer(&link, "/sync/push", &other_device, now),
            Answer::Unsigned { status: 200 }
        );
        let mut tampered = good.clone();
        tampered.body = b"{ }".to_vec();
        assert_eq!(
            read_answer(&link, "/sync/push", &tampered, now),
            Answer::Unsigned { status: 200 }
        );
        let unsigned = Response {
            status: 401,
            headers: Vec::new(),
            body: b"refused".to_vec(),
        };
        assert_eq!(
            read_answer(&link, "/sync/push", &unsigned, now),
            Answer::NotAccepted
        );
        let signed_401 = reply(&link, "/sync/push", 401, b"replay", now, &link.device);
        assert!(matches!(
            read_answer(&link, "/sync/push", &signed_401, now),
            Answer::Signed { status: 401, .. }
        ));
    }

    #[test]
    fn a_request_is_signed_over_its_exact_target() {
        let link = sample();
        let target = pull_target(&link, "1.2");
        let request = signed_request(
            &link,
            "GET",
            target.clone(),
            Vec::new(),
            1000,
            "n0123456789",
        );
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(header("x-zs-device"), Some(link.device.as_str()));
        assert_eq!(header("x-zs-ts"), Some("1000"));
        assert!(auth::verify(
            link.secret.bytes(),
            "GET",
            &target,
            1000,
            "n0123456789",
            b"",
            header("x-zs-sig").unwrap()
        ));
        assert_eq!(header("Content-Type"), None);
        let put = signed_request(
            &link,
            "PUT",
            "/sync/blob/ab".into(),
            vec![1],
            1000,
            "n0123456789",
        );
        assert!(put
            .headers
            .contains(&("Content-Type".into(), "application/octet-stream".into())));
    }
}
