//! The sync protocol's JSON messages (wire version 1) and their bounds.
//!
//! Times are Unix seconds. A `ClearRange` covers `start <= visited_at < end`,
//! as the store's own range removal does.

use std::collections::HashMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The only wire version this build speaks.
pub const WIRE_VERSION: u32 = 1;
/// Largest request or response body either side accepts.
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Visits one message carries at most; the client repeats while more remain.
pub const MAX_VISITS_PER_MESSAGE: usize = 5_000;
/// Tombstones one message carries at most.
pub const MAX_TOMBSTONES_PER_MESSAGE: usize = 1_000;
/// Longest address the store keeps in history.
pub const MAX_URL_BYTES: usize = 8 * 1024;
/// Longest page title the store keeps.
pub const MAX_TITLE_BYTES: usize = zephium_core::item::MAX_PAGE_TITLE_CHARS * 4;
/// Serialized visit bytes one message fills before it stops, so a full
/// message with its tombstones stays under [`MAX_BODY_BYTES`].
pub(crate) const VISIT_BYTES_BUDGET: usize = 6 * 1024 * 1024;
/// Serialized tombstone bytes one message fills before it stops.
pub(crate) const TOMBSTONE_BYTES_BUDGET: usize = 1024 * 1024;
/// Spaces and tabs one session view may hold.
pub const MAX_SESSION_SPACES: usize = zephium_core::session::MAX_SESSION_SPACES;
pub const MAX_SESSION_TABS: usize = zephium_core::session::MAX_SESSION_ITEMS;
/// Longest id the protocol accepts (device and Mac ids are 22 characters).
pub const MAX_ID_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireVisit {
    pub url: String,
    pub title: String,
    pub visited_at: i64,
}

impl WireVisit {
    fn is_valid(&self) -> bool {
        !self.url.is_empty()
            && self.url.len() <= MAX_URL_BYTES
            && self.title.len() <= MAX_TITLE_BYTES
            && self.visited_at > 0
    }

    /// Bytes this visit adds to a message, an upper bound for budgets.
    pub(crate) fn wire_bytes(&self) -> usize {
        // Escaping can at most double plain text; 64 covers keys and digits.
        2 * (self.url.len() + self.title.len()) + 64
    }
}

/// A deletion one side made that the other must repeat.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Tombstone {
    /// Every visit to `url` at or before `at` is gone.
    ForgetUrl { url: String, at: i64 },
    /// Every visit with `start <= visited_at < end` is gone.
    ClearRange { start: i64, end: i64 },
}

impl Tombstone {
    pub fn is_valid(&self) -> bool {
        match self {
            Self::ForgetUrl { url, at } => !url.is_empty() && url.len() <= MAX_URL_BYTES && *at > 0,
            Self::ClearRange { start, end } => *start >= 0 && start <= end,
        }
    }

    /// The tombstone with no time past `latest`, or None when nothing of it
    /// is left. A deletion dated in the future would drop new visits.
    pub fn clamped(self, latest: i64) -> Option<Self> {
        let clamped = match self {
            Self::ForgetUrl { url, at } => Self::ForgetUrl {
                url,
                at: at.min(latest),
            },
            Self::ClearRange { start, end } => Self::ClearRange {
                start,
                end: end.min(latest),
            },
        };
        clamped.is_valid().then_some(clamped)
    }

    pub fn covers(&self, visit: &WireVisit) -> bool {
        match self {
            Self::ForgetUrl { url, at } => visit.url == *url && visit.visited_at <= *at,
            Self::ClearRange { start, end } => {
                *start <= visit.visited_at && visit.visited_at < *end
            }
        }
    }

    pub(crate) fn wire_bytes(&self) -> usize {
        match self {
            Self::ForgetUrl { url, .. } => 2 * url.len() + 64,
            Self::ClearRange { .. } => 64,
        }
    }
}

/// Every tombstone one side knows, for dropping incoming visits they cover.
#[derive(Default, Debug)]
pub struct Coverage {
    forgets: HashMap<String, i64>,
    ranges: Vec<(i64, i64)>,
}

impl Coverage {
    pub fn add(&mut self, tombstone: &Tombstone) {
        match tombstone {
            Tombstone::ForgetUrl { url, at } => {
                let latest = self.forgets.entry(url.clone()).or_insert(*at);
                *latest = (*latest).max(*at);
            }
            Tombstone::ClearRange { start, end } => self.ranges.push((*start, *end)),
        }
    }

    pub fn covers(&self, visit: &WireVisit) -> bool {
        self.forgets
            .get(&visit.url)
            .is_some_and(|at| visit.visited_at <= *at)
            || self
                .ranges
                .iter()
                .any(|(start, end)| *start <= visit.visited_at && visit.visited_at < *end)
    }
}

/// `GET /v1/hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub wire: u32,
    pub mac_id: String,
    /// The Mac profile phones sync with, when it has one.
    pub profile: Option<String>,
}

/// `POST /v1/sync` body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRequest {
    pub wire: u32,
    pub device_id: String,
    /// The Mac profile `mac_cursor` belongs to; another profile restarts at 0.
    pub mac_profile: Option<String>,
    /// The highest Mac `history.id` this device has already taken in.
    pub mac_cursor: i64,
    /// The highest Mac tombstone sequence this device has already taken in.
    pub tombstone_cursor: i64,
    pub visits: Vec<WireVisit>,
    pub tombstones: Vec<Tombstone>,
}

/// `POST /v1/sync` reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncResponse {
    pub wire: u32,
    pub profile: String,
    pub visits: Vec<WireVisit>,
    pub tombstones: Vec<Tombstone>,
    pub mac_cursor: i64,
    pub tombstone_cursor: i64,
    /// More visits or tombstones wait past these cursors.
    pub more: bool,
}

/// One tab of the Mac's saved session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacTab {
    pub url: String,
    pub title: String,
}

/// One space of the Mac's saved session, its tabs in sidebar order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacSpace {
    pub id: String,
    pub name: String,
    pub favorites: Vec<MacTab>,
    pub pinned: Vec<MacTab>,
    pub today: Vec<MacTab>,
}

/// `GET /v1/session`: a read-only view of the Mac's saved session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacSession {
    pub wire: u32,
    pub spaces: Vec<MacSpace>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("message is too large")]
    TooLarge,
    #[error("message is not valid JSON for this endpoint")]
    Malformed,
    #[error("unsupported wire version")]
    Version,
    #[error("message breaks a protocol bound")]
    Invalid,
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_visits(visits: &[WireVisit]) -> bool {
    visits.len() <= MAX_VISITS_PER_MESSAGE && visits.iter().all(WireVisit::is_valid)
}

fn valid_tombstones(tombstones: &[Tombstone]) -> bool {
    tombstones.len() <= MAX_TOMBSTONES_PER_MESSAGE && tombstones.iter().all(Tombstone::is_valid)
}

impl SyncRequest {
    pub fn validate(&self) -> Result<(), WireError> {
        if self.wire != WIRE_VERSION {
            return Err(WireError::Version);
        }
        let profile_ok = self.mac_profile.as_deref().is_none_or(valid_id);
        if !valid_id(&self.device_id)
            || !profile_ok
            || self.mac_cursor < 0
            || self.tombstone_cursor < 0
            || !valid_visits(&self.visits)
            || !valid_tombstones(&self.tombstones)
        {
            return Err(WireError::Invalid);
        }
        Ok(())
    }
}

impl SyncResponse {
    pub fn validate(&self) -> Result<(), WireError> {
        if self.wire != WIRE_VERSION {
            return Err(WireError::Version);
        }
        if !valid_id(&self.profile)
            || self.mac_cursor < 0
            || self.tombstone_cursor < 0
            || !valid_visits(&self.visits)
            || !valid_tombstones(&self.tombstones)
        {
            return Err(WireError::Invalid);
        }
        Ok(())
    }
}

impl Hello {
    pub fn validate(&self) -> Result<(), WireError> {
        if self.wire != WIRE_VERSION {
            return Err(WireError::Version);
        }
        if !valid_id(&self.mac_id) || !self.profile.as_deref().is_none_or(valid_id) {
            return Err(WireError::Invalid);
        }
        Ok(())
    }
}

impl MacSession {
    pub fn validate(&self) -> Result<(), WireError> {
        if self.wire != WIRE_VERSION {
            return Err(WireError::Version);
        }
        let tabs: usize = self
            .spaces
            .iter()
            .map(|space| space.favorites.len() + space.pinned.len() + space.today.len())
            .sum();
        let fields_ok = self.spaces.iter().all(|space| {
            valid_id(&space.id)
                && space.name.len() <= MAX_TITLE_BYTES
                && [&space.favorites, &space.pinned, &space.today]
                    .into_iter()
                    .flatten()
                    .all(|tab| {
                        !tab.url.is_empty()
                            && tab.url.len() <= MAX_URL_BYTES
                            && tab.title.len() <= MAX_TITLE_BYTES
                    })
        });
        if self.spaces.len() > MAX_SESSION_SPACES || tabs > MAX_SESSION_TABS || !fields_ok {
            return Err(WireError::Invalid);
        }
        Ok(())
    }
}

/// Parses one bounded message body.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WireError> {
    if bytes.len() > MAX_BODY_BYTES {
        return Err(WireError::TooLarge);
    }
    serde_json::from_slice(bytes).map_err(|_| WireError::Malformed)
}

/// Serializes one message, refusing one past the body bound.
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, WireError> {
    let bytes = serde_json::to_vec(message).map_err(|_| WireError::Malformed)?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(WireError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(url: &str, visited_at: i64) -> WireVisit {
        WireVisit {
            url: url.into(),
            title: "T".into(),
            visited_at,
        }
    }

    fn request() -> SyncRequest {
        SyncRequest {
            wire: WIRE_VERSION,
            device_id: "device_1".into(),
            mac_profile: None,
            mac_cursor: 0,
            tombstone_cursor: 0,
            visits: vec![visit("https://a.example/", 10)],
            tombstones: vec![],
        }
    }

    #[test]
    fn tombstones_never_reach_past_the_latest_time() {
        let cases = [
            (
                "future forget",
                Tombstone::ForgetUrl {
                    url: "https://a.example/".into(),
                    at: 900,
                },
                Some(Tombstone::ForgetUrl {
                    url: "https://a.example/".into(),
                    at: 500,
                }),
            ),
            (
                "future range end",
                Tombstone::ClearRange { start: 0, end: 900 },
                Some(Tombstone::ClearRange { start: 0, end: 500 }),
            ),
            (
                "range wholly in the future",
                Tombstone::ClearRange {
                    start: 600,
                    end: 900,
                },
                None,
            ),
            (
                "past range",
                Tombstone::ClearRange { start: 0, end: 10 },
                Some(Tombstone::ClearRange { start: 0, end: 10 }),
            ),
        ];
        for (name, tombstone, expected) in cases {
            assert_eq!(tombstone.clamped(500), expected, "{name}");
        }
    }

    #[test]
    fn tombstone_coverage_is_bounded_by_its_time() {
        let forget = Tombstone::ForgetUrl {
            url: "https://a.example/".into(),
            at: 100,
        };
        let range = Tombstone::ClearRange {
            start: 200,
            end: 300,
        };
        let cases = [
            (
                "forgotten before",
                &forget,
                visit("https://a.example/", 99),
                true,
            ),
            (
                "forgotten at",
                &forget,
                visit("https://a.example/", 100),
                true,
            ),
            (
                "visited again after",
                &forget,
                visit("https://a.example/", 101),
                false,
            ),
            (
                "other address",
                &forget,
                visit("https://b.example/", 50),
                false,
            ),
            (
                "range start",
                &range,
                visit("https://a.example/", 200),
                true,
            ),
            (
                "range inside",
                &range,
                visit("https://a.example/", 299),
                true,
            ),
            (
                "range end is open",
                &range,
                visit("https://a.example/", 300),
                false,
            ),
            (
                "before range",
                &range,
                visit("https://a.example/", 199),
                false,
            ),
        ];
        for (name, tombstone, visit, expected) in cases {
            assert_eq!(tombstone.covers(&visit), expected, "{name}");
            let mut coverage = Coverage::default();
            coverage.add(tombstone);
            assert_eq!(coverage.covers(&visit), expected, "{name} (coverage)");
        }
    }

    /// A case name, the change that breaks a request, and the refusal.
    type BrokenRequest = (&'static str, fn(&mut SyncRequest), WireError);

    #[test]
    fn requests_out_of_bounds_are_refused() {
        let cases: [BrokenRequest; 8] = [
            ("wire version", |r| r.wire = 2, WireError::Version),
            ("empty device", |r| r.device_id.clear(), WireError::Invalid),
            (
                "device charset",
                |r| r.device_id = "a b".into(),
                WireError::Invalid,
            ),
            ("negative cursor", |r| r.mac_cursor = -1, WireError::Invalid),
            (
                "url too long",
                |r| r.visits[0].url = "x".repeat(MAX_URL_BYTES + 1),
                WireError::Invalid,
            ),
            (
                "zero time",
                |r| r.visits[0].visited_at = 0,
                WireError::Invalid,
            ),
            (
                "too many visits",
                |r| r.visits = vec![visit("https://a.example/", 1); MAX_VISITS_PER_MESSAGE + 1],
                WireError::Invalid,
            ),
            (
                "inverted range",
                |r| r.tombstones = vec![Tombstone::ClearRange { start: 5, end: 4 }],
                WireError::Invalid,
            ),
        ];
        assert_eq!(request().validate(), Ok(()));
        for (name, change, expected) in cases {
            let mut request = request();
            change(&mut request);
            assert_eq!(request.validate(), Err(expected), "{name}");
        }
    }

    #[test]
    fn decode_refuses_malformed_and_oversize_bodies() {
        assert_eq!(decode::<SyncRequest>(b"{"), Err(WireError::Malformed));
        assert_eq!(
            decode::<SyncRequest>(br#"{"wire":1}"#),
            Err(WireError::Malformed)
        );
        let huge = vec![b' '; MAX_BODY_BYTES + 1];
        assert_eq!(decode::<SyncRequest>(&huge), Err(WireError::TooLarge));
        let bytes = encode(&request()).unwrap();
        assert_eq!(decode::<SyncRequest>(&bytes), Ok(request()));
    }

    #[test]
    fn tombstones_use_tagged_json() {
        let json = serde_json::to_string(&Tombstone::ForgetUrl {
            url: "https://a.example/".into(),
            at: 5,
        })
        .unwrap();
        assert_eq!(
            json,
            r#"{"kind":"forget_url","url":"https://a.example/","at":5}"#
        );
        let range: Tombstone =
            serde_json::from_str(r#"{"kind":"clear_range","start":1,"end":2}"#).unwrap();
        assert_eq!(range, Tombstone::ClearRange { start: 1, end: 2 });
    }
}
