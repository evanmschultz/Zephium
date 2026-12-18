//! Request signatures. Every request carries its device id, a Unix time, a
//! random nonce and `HMAC-SHA256(secret, method \n path \n ts \n nonce \n
//! hex(sha256(body)))`. WireGuard already encrypts the tailnet, so the
//! signature only proves which paired device is speaking.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hmac};

pub const HEADER_DEVICE: &str = "x-zs-device";
pub const HEADER_TS: &str = "x-zs-ts";
pub const HEADER_NONCE: &str = "x-zs-nonce";
pub const HEADER_SIG: &str = "x-zs-sig";
/// The method a reply signs in place of a request method. A reply signs its
/// request's path and nonce with its own time, so it answers that request.
pub const REPLY_METHOD: &str = "REPLY";

/// A request whose time is further than this from the server's is refused.
pub const MAX_CLOCK_SKEW_SECS: i64 = 120;
/// Bytes of a device secret.
pub const SECRET_BYTES: usize = 32;
/// Bytes of a device or Mac id before encoding.
pub const ID_BYTES: usize = 16;
/// Bytes of a request nonce before encoding.
pub const NONCE_BYTES: usize = 16;
/// Signatures remembered for replay refusal; past this the oldest go.
const MAX_REMEMBERED_SIGNATURES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the system random source failed")]
pub struct RandomError;

pub fn random_bytes<const N: usize>() -> Result<[u8; N], RandomError> {
    let mut bytes = [0u8; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| RandomError)?;
    Ok(bytes)
}

/// A new random id: 16 bytes in URL-safe base64.
pub fn new_id() -> Result<String, RandomError> {
    Ok(b64(&random_bytes::<ID_BYTES>()?))
}

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn signing_input(method: &str, path: &str, ts: i64, nonce: &str, body: &[u8]) -> Vec<u8> {
    let body_hash = digest::digest(&digest::SHA256, body);
    let mut hex = String::with_capacity(64);
    for byte in body_hash.as_ref() {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("{method}\n{path}\n{ts}\n{nonce}\n{hex}").into_bytes()
}

/// The `x-zs-sig` value for one request.
pub fn sign(secret: &[u8], method: &str, path: &str, ts: i64, nonce: &str, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    b64(hmac::sign(&key, &signing_input(method, path, ts, nonce, body)).as_ref())
}

/// Checks a signature in constant time.
pub fn verify(
    secret: &[u8],
    method: &str,
    path: &str,
    ts: i64,
    nonce: &str,
    body: &[u8],
    signature: &str,
) -> bool {
    let Some(tag) = unb64(signature) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    hmac::verify(&key, &signing_input(method, path, ts, nonce, body), &tag).is_ok()
}

pub fn timestamp_fresh(ts: i64, now: i64) -> bool {
    ts.checked_sub(now)
        .is_some_and(|skew| skew.abs() <= MAX_CLOCK_SKEW_SECS)
}

/// Refuses a signature seen inside the clock window, so a captured request
/// cannot run twice.
#[derive(Default)]
pub struct ReplayGuard {
    seen: HashMap<String, i64>,
}

impl ReplayGuard {
    /// True the first time `signature` is seen; it is then remembered until
    /// its request time leaves the window.
    pub fn admit(&mut self, signature: &str, ts: i64, now: i64) -> bool {
        self.seen
            .retain(|_, seen_ts| now.saturating_sub(*seen_ts) <= 2 * MAX_CLOCK_SKEW_SECS);
        if self.seen.contains_key(signature) {
            return false;
        }
        if self.seen.len() >= MAX_REMEMBERED_SIGNATURES {
            if let Some(oldest) = self
                .seen
                .iter()
                .min_by_key(|(_, seen_ts)| **seen_ts)
                .map(|(key, _)| key.clone())
            {
                self.seen.remove(&oldest);
            }
        }
        self.seen.insert(signature.to_owned(), ts);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A case name, then the secret, method, path, time, nonce and body.
    type SignedParts<'a> = (&'a str, &'a [u8], &'a str, &'a str, i64, &'a str, &'a [u8]);

    #[test]
    fn signature_binds_every_signed_part() {
        let secret = [7u8; SECRET_BYTES];
        let sig = sign(&secret, "POST", "/v1/sync", 1000, "n1", b"{}");
        assert!(verify(&secret, "POST", "/v1/sync", 1000, "n1", b"{}", &sig));
        let cases: [SignedParts<'_>; 6] = [
            (
                "secret",
                &[8u8; SECRET_BYTES],
                "POST",
                "/v1/sync",
                1000,
                "n1",
                b"{}",
            ),
            ("method", &secret, "GET", "/v1/sync", 1000, "n1", b"{}"),
            ("path", &secret, "POST", "/v1/hello", 1000, "n1", b"{}"),
            ("time", &secret, "POST", "/v1/sync", 1001, "n1", b"{}"),
            ("nonce", &secret, "POST", "/v1/sync", 1000, "n2", b"{}"),
            ("body", &secret, "POST", "/v1/sync", 1000, "n1", b"{ }"),
        ];
        for (name, secret, method, path, ts, nonce, body) in cases {
            assert!(
                !verify(secret, method, path, ts, nonce, body, &sig),
                "{name}"
            );
        }
        assert!(!verify(
            &secret,
            "POST",
            "/v1/sync",
            1000,
            "n1",
            b"{}",
            "not base64!"
        ));
    }

    #[test]
    fn timestamps_outside_the_window_are_stale() {
        let cases = [
            (1000, 1000, true),
            (880, 1000, true),
            (879, 1000, false),
            (1120, 1000, true),
            (1121, 1000, false),
            (i64::MIN, 1000, false),
        ];
        for (ts, now, fresh) in cases {
            assert_eq!(timestamp_fresh(ts, now), fresh, "ts {ts} now {now}");
        }
    }

    #[test]
    fn replayed_signatures_are_refused_inside_the_window() {
        let mut guard = ReplayGuard::default();
        assert!(guard.admit("a", 1000, 1000));
        assert!(!guard.admit("a", 1000, 1100));
        assert!(guard.admit("b", 1000, 1100));
        assert!(guard.admit("a", 1000, 1000 + 2 * MAX_CLOCK_SKEW_SECS + 1));
    }

    #[test]
    fn ids_are_random_and_url_safe() {
        let a = new_id().unwrap();
        let b = new_id().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 22);
        assert_eq!(unb64(&a).map(|bytes| bytes.len()), Some(ID_BYTES));
    }
}
