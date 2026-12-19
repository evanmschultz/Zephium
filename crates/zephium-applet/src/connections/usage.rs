//! Each connection's daily cap: tokens counted from the answers' `usage`
//! objects, and requests, the backstop that always applies. The day is the
//! device's local day ([`LocalClock`]). Today's counts are kept in
//! the applet's folder (`usage.json`, owner-only), so they survive a
//! relaunch; they are this device's own and never synced.
//!
//! A request is counted when it is admitted, before it is sent, so a
//! request whose answer never comes still counts. Its tokens are added when
//! its answer has been read: from the JSON body's `usage` (its
//! `total_tokens`, else its input and output tokens added), or, for a
//! stream, from the `data:` events that carry one, read as the parts pass
//! ([`Metered`]) without changing what the page receives. An answer with no
//! usage object adds no tokens: an OpenAI chat stream sent without
//! `stream_options.include_usage`, or a stream the page cancels before its
//! usage comes, is counted as a request only. Over a cap a new request is
//! refused with one fixed sentence; a stream already running is not cut.
//!
//! The token cap is checked when a request is admitted, and its tokens are
//! known only after its answer. So requests admitted together just under
//! the cap may each go over it by their own answer's size: the cap stops
//! the next request, not the ones already sent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::net::{NetError, Parts};
use crate::{files, Clock};

/// A [`Clock`] that also knows the device's time zone, so a day is the
/// device's local day.
pub trait LocalClock: Clock {
    /// Seconds east of UTC of the device's zone at `at_ms`.
    fn utc_offset_s(&self, at_ms: u64) -> i32;
}

/// The token cap a new connection gets: tokens a day.
pub const DEFAULT_TOKEN_CAP: u64 = 2_000_000;
/// The request cap a new connection gets: requests a day.
pub const DEFAULT_REQUEST_CAP: u64 = 2_000;
/// Highest token cap the owner may set.
pub const MAX_TOKEN_CAP: u64 = 1_000_000_000_000;
/// Highest request cap the owner may set.
pub const MAX_REQUEST_CAP: u64 = 10_000_000;
/// The file, in the applet's folder.
pub const USAGE_FILE: &str = "usage.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;
const DAY_MS: i64 = 86_400_000;
/// Longest `data:` line read for a usage object; a longer one is skipped.
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// The refusal when today's tokens reached the cap.
pub const TOKEN_CAP_REACHED: &str = "connections.request: this connection has used its tokens for today; the cap resets at midnight, this device's time";
/// The refusal when today's requests reached the cap.
pub const REQUEST_CAP_REACHED: &str = "connections.request: this connection has made its requests for today; the cap resets at midnight, this device's time";

/// A connection's caps; 0 means no cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub tokens: u64,
    pub requests: u64,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            tokens: DEFAULT_TOKEN_CAP,
            requests: DEFAULT_REQUEST_CAP,
        }
    }
}

impl Caps {
    /// Checks caps the owner set.
    pub fn checked(tokens: u64, requests: u64) -> Result<Self, String> {
        if tokens > MAX_TOKEN_CAP {
            return Err("the token cap must be at most 1,000,000,000,000 a day".into());
        }
        if requests > MAX_REQUEST_CAP {
            return Err("the request cap must be at most 10,000,000 a day".into());
        }
        Ok(Self { tokens, requests })
    }
}

/// Caps the owner changes; `None` keeps the one there.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CapsChange {
    pub tokens: Option<u64>,
    pub requests: Option<u64>,
}

impl CapsChange {
    /// `caps` with this change, checked.
    pub fn applied_to(self, caps: Caps) -> Result<Caps, String> {
        Caps::checked(
            self.tokens.unwrap_or(caps.tokens),
            self.requests.unwrap_or(caps.requests),
        )
    }
}

/// Today's use of one connection, as the page and Settings see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub tokens_today: u64,
    pub requests_today: u64,
    /// 0: no cap.
    pub token_cap: u64,
    /// 0: no cap.
    pub request_cap: u64,
    /// Epoch milliseconds of the next local midnight, when both counts go
    /// back to 0.
    pub resets_at: u64,
}

/// The device's local day of `at_ms`: days since 1970-01-01 there.
pub fn local_day(clock: &dyn LocalClock, at_ms: u64) -> i64 {
    let local =
        i64::try_from(at_ms).unwrap_or(i64::MAX) + i64::from(clock.utc_offset_s(at_ms)) * 1000;
    local.div_euclid(DAY_MS)
}

/// Epoch milliseconds of the local midnight that starts the day after
/// `day`: once refined, so a change of offset that night (summer time) is
/// followed.
pub fn next_midnight(clock: &dyn LocalClock, day: i64, now_ms: u64) -> u64 {
    let local = (day + 1).saturating_mul(DAY_MS);
    let at = |offset_s: i32| u64::try_from(local - i64::from(offset_s) * 1000).unwrap_or(0);
    let guess = at(clock.utc_offset_s(now_ms));
    at(clock.utc_offset_s(guess))
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Counts {
    tokens: u64,
    requests: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    v: u32,
    /// The local day the counts are of.
    day: i64,
    connections: BTreeMap<String, Counts>,
}

/// One applet's daily counts. Each change is written before it is
/// answered; a file that does not read starts the day over at 0.
#[derive(Debug)]
pub struct Meter {
    path: PathBuf,
    kept: Mutex<Option<Kept>>,
}

impl Meter {
    /// `root` is the applet's folder.
    pub fn new(root: &Path) -> Self {
        Self {
            path: root.join(USAGE_FILE),
            kept: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Kept>> {
        self.kept.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The counts of `day`: read once, then kept in memory; another day's
    /// are dropped.
    fn today<'a>(&self, kept: &'a mut Option<Kept>, day: i64) -> &'a mut Kept {
        let kept = kept.get_or_insert_with(|| {
            files::read_json::<Kept>(&self.path, MAX_FILE_BYTES)
                .filter(|k| k.v == 1)
                .unwrap_or_default()
        });
        if kept.day != day || kept.v != 1 {
            *kept = Kept {
                v: 1,
                day,
                connections: BTreeMap::new(),
            };
        }
        kept
    }

    fn save(&self, kept: &Kept) -> Result<(), String> {
        let bytes = serde_json::to_vec(kept).map_err(|e| e.to_string())?;
        files::write_private(&self.path, &bytes)
            .map_err(|_| "connections.request: today's use could not be saved".to_owned())
    }

    /// Admits one request of `connection` under `caps` and counts it, or
    /// refuses it with [`TOKEN_CAP_REACHED`] or [`REQUEST_CAP_REACHED`].
    pub fn admit(
        &self,
        connection: &str,
        caps: Caps,
        clock: &dyn LocalClock,
    ) -> Result<(), String> {
        let day = local_day(clock, clock.now_ms());
        let mut guard = self.lock();
        let kept = self.today(&mut guard, day);
        let counts = kept.connections.entry(connection.to_owned()).or_default();
        if caps.tokens > 0 && counts.tokens >= caps.tokens {
            return Err(TOKEN_CAP_REACHED.into());
        }
        if caps.requests > 0 && counts.requests >= caps.requests {
            return Err(REQUEST_CAP_REACHED.into());
        }
        counts.requests += 1;
        let result = self.save(kept);
        if result.is_err() {
            // Not kept, so not counted: the request is not sent either.
            if let Some(counts) = kept.connections.get_mut(connection) {
                counts.requests -= 1;
            }
        }
        result
    }

    /// Adds an answer's tokens to today's count of `connection`.
    pub fn add_tokens(
        &self,
        connection: &str,
        tokens: u64,
        clock: &dyn LocalClock,
    ) -> Result<(), String> {
        let day = local_day(clock, clock.now_ms());
        let mut guard = self.lock();
        let kept = self.today(&mut guard, day);
        let counts = kept.connections.entry(connection.to_owned()).or_default();
        counts.tokens = counts.tokens.saturating_add(tokens);
        self.save(kept)
    }

    /// Today's use of `connection` under `caps`.
    pub fn usage(&self, connection: &str, caps: Caps, clock: &dyn LocalClock) -> Usage {
        let now = clock.now_ms();
        let day = local_day(clock, now);
        let mut guard = self.lock();
        let kept = self.today(&mut guard, day);
        let counts = kept
            .connections
            .get(connection)
            .copied()
            .unwrap_or_default();
        Usage {
            tokens_today: counts.tokens,
            requests_today: counts.requests,
            token_cap: caps.tokens,
            request_cap: caps.requests,
            resets_at: next_midnight(clock, day, now),
        }
    }
}

/// The tokens one usage object names. A total, where there is one, wins;
/// else its parts are added (Anthropic gives no total).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counted {
    total: Option<u64>,
    input: Option<u64>,
    output: Option<u64>,
}

impl Counted {
    /// The usage object of a JSON value: `usage`, `response.usage` (the last
    /// event of a Responses stream) or `message.usage` (Anthropic's
    /// `message_start`).
    fn of(value: &Value) -> Option<Self> {
        let usage = [Some(value), value.get("response"), value.get("message")]
            .into_iter()
            .flatten()
            .find_map(|v| v.get("usage").filter(|u| u.is_object()))?;
        let field = |name: &str| usage.get(name).and_then(Value::as_u64);
        let input = [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .into_iter()
        .filter_map(field)
        .reduce(u64::saturating_add);
        let counted = Self {
            total: field("total_tokens"),
            input,
            output: field("output_tokens"),
        };
        (counted != Self::default()).then_some(counted)
    }

    fn tokens(self) -> Option<u64> {
        self.total.or(match (self.input, self.output) {
            (None, None) => None,
            (input, output) => Some(input.unwrap_or(0).saturating_add(output.unwrap_or(0))),
        })
    }

    /// A later event's usage: its total replaces the one before; each part
    /// keeps its largest, since a stream's counts only grow.
    fn then(self, later: Self) -> Self {
        let most = |a: Option<u64>, b: Option<u64>| a.max(b);
        Self {
            total: later.total.or(self.total),
            input: most(self.input, later.input),
            output: most(self.output, later.output),
        }
    }
}

/// The tokens a JSON value says it used: `usage.total_tokens`, else
/// `usage.input_tokens + usage.output_tokens`; the usage may also sit in
/// `response` or `message` ([`Counted::of`]).
pub fn tokens_in(value: &Value) -> Option<u64> {
    Counted::of(value)?.tokens()
}

/// The tokens a whole answer's body says it used, when it is JSON.
pub fn tokens_in_body(body: &[u8]) -> Option<u64> {
    tokens_in(&serde_json::from_slice(body).ok()?)
}

/// Reads server-sent event lines as bytes arrive, in parts cut anywhere,
/// and keeps the tokens of the last `data:` event that carries a usage
/// object.
#[derive(Debug, Default)]
pub struct UsageScan {
    line: Vec<u8>,
    /// The line being read is too long to read; it is skipped to its end.
    skipping: bool,
    counted: Option<Counted>,
}

impl UsageScan {
    pub fn push(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while let Some(at) = rest.iter().position(|&b| b == b'\n') {
            self.take(&rest[..at]);
            self.end_line();
            rest = &rest[at + 1..];
        }
        self.take(rest);
    }

    fn take(&mut self, bytes: &[u8]) {
        if self.skipping {
            return;
        }
        if self.line.len() + bytes.len() > MAX_LINE_BYTES {
            self.line.clear();
            self.skipping = true;
            return;
        }
        self.line.extend_from_slice(bytes);
    }

    fn end_line(&mut self) {
        let line = std::mem::take(&mut self.line);
        if !std::mem::take(&mut self.skipping) {
            self.read(&line);
        }
    }

    fn read(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        // Only a line that names usage is parsed.
        if !data.windows(5).any(|w| w == b"usage") {
            return;
        }
        if let Some(later) = serde_json::from_slice::<Value>(data)
            .ok()
            .as_ref()
            .and_then(Counted::of)
        {
            self.counted = Some(self.counted.unwrap_or_default().then(later));
        }
    }

    /// The stream ended: a last line with no newline is read too.
    pub fn finish(&mut self) -> Option<u64> {
        if !self.line.is_empty() {
            self.end_line();
        }
        self.counted.and_then(Counted::tokens)
    }
}

/// A stream's parts, passed on unchanged while a [`UsageScan`] reads them.
pub struct Metered<'a> {
    pub parts: &'a mut dyn Parts,
    pub scan: UsageScan,
}

impl Parts for Metered<'_> {
    fn next_part(&mut self, max: usize) -> Result<Option<Vec<u8>>, NetError> {
        let part = self.parts.next_part(max)?;
        if let Some(bytes) = &part {
            self.scan.push(bytes);
        }
        Ok(part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const HOUR_MS: u64 = 3_600_000;
    /// 2026-12-18T00:00:00Z.
    const DEC_18: u64 = 1_797_552_000_000;

    /// A clock set by hand, in a zone `offset_s` east of UTC, which may
    /// change at `switch_ms` (to `after_s`).
    struct Hand {
        now: AtomicU64,
        offset_s: i32,
        switch_ms: u64,
        after_s: i32,
    }

    impl Hand {
        fn new(now: u64, offset_s: i32) -> Self {
            Self {
                now: AtomicU64::new(now),
                offset_s,
                switch_ms: u64::MAX,
                after_s: offset_s,
            }
        }

        fn set(&self, now: u64) {
            self.now.store(now, Ordering::SeqCst);
        }
    }

    impl Clock for Hand {
        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::SeqCst)
        }
    }

    impl LocalClock for Hand {
        fn utc_offset_s(&self, at_ms: u64) -> i32 {
            if at_ms >= self.switch_ms {
                self.after_s
            } else {
                self.offset_s
            }
        }
    }

    const ONE: Caps = Caps {
        tokens: 100,
        requests: 3,
    };

    #[test]
    fn the_day_is_the_device_s_local_day() {
        // 23:30 UTC on the 17th is 00:30 on the 18th in Stockholm (+1).
        let stockholm = Hand::new(DEC_18 - HOUR_MS / 2, 3600);
        let utc = Hand::new(DEC_18 - HOUR_MS / 2, 0);
        let day = local_day(&stockholm, stockholm.now_ms());
        assert_eq!(day, local_day(&utc, utc.now_ms()) + 1);
        // Its day ends at 23:00 UTC on the 18th.
        assert_eq!(
            next_midnight(&stockholm, day, stockholm.now_ms()),
            DEC_18 + 23 * HOUR_MS
        );
        // West of UTC: 01:00 UTC on the 18th is still the 17th in New York.
        let new_york = Hand::new(DEC_18 + HOUR_MS, -5 * 3600);
        assert_eq!(
            local_day(&new_york, new_york.now_ms()),
            local_day(&utc, DEC_18) - 1
        );
        assert_eq!(
            next_midnight(
                &new_york,
                local_day(&new_york, DEC_18 + HOUR_MS),
                DEC_18 + HOUR_MS
            ),
            DEC_18 + 5 * HOUR_MS
        );
        // An offset that changes during the night is followed.
        let mut spring = Hand::new(DEC_18 + HOUR_MS, 3600);
        spring.switch_ms = DEC_18 + 2 * HOUR_MS;
        spring.after_s = 7200;
        let day = local_day(&spring, spring.now_ms());
        assert_eq!(
            next_midnight(&spring, day, spring.now_ms()),
            DEC_18 + 22 * HOUR_MS
        );
    }

    #[test]
    fn counts_go_back_to_zero_at_local_midnight_and_survive_a_relaunch() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Hand::new(DEC_18 + 22 * HOUR_MS, 3600);
        let meter = Meter::new(dir.path());
        meter.admit("openai", ONE, &clock).unwrap();
        meter.add_tokens("openai", 40, &clock).unwrap();
        // A relaunch reads today's counts back.
        let again = Meter::new(dir.path());
        let usage = again.usage("openai", ONE, &clock);
        assert_eq!(
            usage,
            Usage {
                tokens_today: 40,
                requests_today: 1,
                token_cap: 100,
                request_cap: 3,
                resets_at: DEC_18 + 23 * HOUR_MS,
            }
        );
        // 22:59:59 UTC is still the same day; 23:00 UTC is midnight here.
        clock.set(DEC_18 + 23 * HOUR_MS - 1);
        assert_eq!(again.usage("openai", ONE, &clock).requests_today, 1);
        clock.set(DEC_18 + 23 * HOUR_MS);
        let usage = again.usage("openai", ONE, &clock);
        assert_eq!((usage.tokens_today, usage.requests_today), (0, 0));
        assert_eq!(usage.resets_at, DEC_18 + 47 * HOUR_MS);
        // Another connection is counted apart.
        again.admit("local", ONE, &clock).unwrap();
        assert_eq!(again.usage("openai", ONE, &clock).requests_today, 0);
        assert_eq!(again.usage("local", ONE, &clock).requests_today, 1);
        // The file is owner-only and holds counts, nothing else.
        let text = std::fs::read_to_string(dir.path().join(USAGE_FILE)).unwrap();
        assert!(text.contains("\"local\""));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(USAGE_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn over_a_cap_a_request_is_refused_with_its_sentence() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Hand::new(DEC_18 + HOUR_MS, 0);
        let meter = Meter::new(dir.path());
        for _ in 0..3 {
            meter.admit("openai", ONE, &clock).unwrap();
        }
        assert_eq!(
            meter.admit("openai", ONE, &clock),
            Err(REQUEST_CAP_REACHED.to_owned())
        );
        // A refused request is not counted.
        assert_eq!(meter.usage("openai", ONE, &clock).requests_today, 3);
        // Tokens at the cap refuse the next request, whatever the requests.
        let roomy = Caps {
            tokens: 100,
            requests: 0,
        };
        meter.add_tokens("openai", 99, &clock).unwrap();
        meter.admit("openai", roomy, &clock).unwrap();
        meter.add_tokens("openai", 1, &clock).unwrap();
        assert_eq!(
            meter.admit("openai", roomy, &clock),
            Err(TOKEN_CAP_REACHED.to_owned())
        );
        // Tomorrow it is admitted again.
        clock.set(DEC_18 + 25 * HOUR_MS);
        meter.admit("openai", ONE, &clock).unwrap();
    }

    #[test]
    fn the_refusals_name_the_cap_and_when_it_resets() {
        for (words, cap) in [
            (TOKEN_CAP_REACHED, "tokens"),
            (REQUEST_CAP_REACHED, "requests"),
        ] {
            assert!(words.starts_with("connections.request: "), "{words}");
            assert!(words.contains(cap), "{words}");
            assert!(
                words.contains("resets at midnight, this device's time"),
                "{words}"
            );
        }
    }

    #[test]
    fn a_cap_of_zero_is_no_cap() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Hand::new(DEC_18, 0);
        // Far over both default caps already today.
        let day = local_day(&clock, DEC_18);
        std::fs::write(
            dir.path().join(USAGE_FILE),
            format!(r#"{{"v":1,"day":{day},"connections":{{"openai":{{"tokens":10000000,"requests":5000}}}}}}"#),
        )
        .unwrap();
        let meter = Meter::new(dir.path());
        assert_eq!(
            meter.admit("openai", Caps::default(), &clock),
            Err(TOKEN_CAP_REACHED.to_owned())
        );
        let none = Caps::checked(0, 0).unwrap();
        meter.admit("openai", none, &clock).unwrap();
        meter.add_tokens("openai", 5, &clock).unwrap();
        let usage = meter.usage("openai", none, &clock);
        assert_eq!(
            (
                usage.tokens_today,
                usage.requests_today,
                usage.token_cap,
                usage.request_cap
            ),
            (10_000_005, 5001, 0, 0)
        );
    }

    #[test]
    fn caps_have_defaults_and_bounds() {
        assert_eq!(
            Caps::default(),
            Caps {
                tokens: 2_000_000,
                requests: 2_000
            }
        );
        assert!(Caps::checked(MAX_TOKEN_CAP, MAX_REQUEST_CAP).is_ok());
        assert!(Caps::checked(MAX_TOKEN_CAP + 1, 1).is_err());
        assert!(Caps::checked(1, MAX_REQUEST_CAP + 1).is_err());
    }

    #[test]
    fn a_damaged_file_starts_the_day_over_and_is_written_whole_again() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(USAGE_FILE), b"{ no").unwrap();
        let clock = Hand::new(DEC_18, 0);
        let meter = Meter::new(dir.path());
        assert_eq!(meter.usage("openai", ONE, &clock).requests_today, 0);
        meter.admit("openai", ONE, &clock).unwrap();
        assert_eq!(
            Meter::new(dir.path())
                .usage("openai", ONE, &clock)
                .requests_today,
            1
        );
    }

    #[test]
    fn a_count_that_cannot_be_kept_refuses_the_request() {
        let dir = tempfile::tempdir().unwrap();
        // A folder in the file's place cannot be replaced by a file.
        std::fs::create_dir(dir.path().join(USAGE_FILE)).unwrap();
        let clock = Hand::new(DEC_18, 0);
        let meter = Meter::new(dir.path());
        assert_eq!(
            meter.admit("openai", ONE, &clock),
            Err("connections.request: today's use could not be saved".to_owned())
        );
        assert_eq!(meter.usage("openai", ONE, &clock).requests_today, 0);
    }

    #[test]
    fn tokens_are_read_from_a_whole_body() {
        let cases: [(&[u8], Option<u64>); 7] = [
            (
                br#"{"id":"x","usage":{"prompt_tokens":9,"completion_tokens":12,"total_tokens":21}}"#,
                Some(21),
            ),
            (br#"{"response":{"usage":{"total_tokens":5}}}"#, Some(5)),
            (br#"{"id":"x","choices":[]}"#, None),
            (br#"{"usage":{"total_tokens":-1}}"#, None),
            (br#"{"usage":{"total_tokens":"21"}}"#, None),
            (b"not json", None),
            (b"", None),
        ];
        for (body, want) in cases {
            assert_eq!(
                tokens_in_body(body),
                want,
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn an_answer_with_input_and_output_but_no_total_counts_both() {
        let cases: [(&[u8], Option<u64>); 5] = [
            // Anthropic Messages: no total, only the parts.
            (
                br#"{"type":"message","usage":{"input_tokens":25,"output_tokens":15}}"#,
                Some(40),
            ),
            // Its cache reads and writes are tokens too.
            (
                br#"{"usage":{"input_tokens":5,"cache_creation_input_tokens":3,"cache_read_input_tokens":2,"output_tokens":1}}"#,
                Some(11),
            ),
            // One part alone still counts.
            (br#"{"usage":{"output_tokens":6}}"#, Some(6)),
            // A total, where there is one, wins.
            (
                br#"{"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":9}}"#,
                Some(9),
            ),
            (br#"{"usage":{"input_tokens":"5"}}"#, None),
        ];
        for (body, want) in cases {
            assert_eq!(
                tokens_in_body(body),
                want,
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn an_anthropic_stream_counts_its_input_and_its_last_output() {
        // The input comes in message_start's message; the output grows in
        // each message_delta, the last one holding the whole count.
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"usage\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":8}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":15}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let mut scan = UsageScan::default();
        scan.push(sse.as_bytes());
        assert_eq!(scan.finish(), Some(40));
        // Cut off after message_start, its input still counts.
        let mut scan = UsageScan::default();
        scan.push(br#"data: {"type":"message_start","message":{"usage":{"input_tokens":25,"output_tokens":1}}}"#);
        scan.push(b"\n\n");
        assert_eq!(scan.finish(), Some(26));
    }

    /// Parts handed out one by one.
    struct Script(Vec<Vec<u8>>);

    impl Parts for Script {
        fn next_part(&mut self, _max: usize) -> Result<Option<Vec<u8>>, NetError> {
            Ok((!self.0.is_empty()).then(|| self.0.remove(0)))
        }
    }

    #[test]
    fn a_stream_split_anywhere_gives_its_last_usage_and_passes_unchanged() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hej\"}}],\"usage\":null}\r\n\r\n",
            ": a comment about usage\n\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":7}}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"total_tokens\":30}}\r\n\r\n",
            "data: [DONE]\n\n",
        )
        .as_bytes();
        // Every cut of the stream into two parts, and one byte at a time.
        let mut splits: Vec<Vec<Vec<u8>>> = (0..=sse.len())
            .map(|at| vec![sse[..at].to_vec(), sse[at..].to_vec()])
            .collect();
        splits.push(sse.iter().map(|&b| vec![b]).collect());
        for parts in splits {
            let mut script = Script(parts.clone());
            let mut metered = Metered {
                parts: &mut script,
                scan: UsageScan::default(),
            };
            let mut passed = Vec::new();
            while let Some(part) = metered.next_part(64).unwrap() {
                passed.extend_from_slice(&part);
            }
            assert_eq!(passed, sse);
            assert_eq!(metered.scan.finish(), Some(30), "{parts:?}");
        }
        // A last event with no newline at the end still counts.
        let mut scan = UsageScan::default();
        scan.push(b"data: {\"usage\":{\"total_tokens\":4}}");
        assert_eq!(scan.finish(), Some(4));
        // A Responses stream carries usage inside its last event's response.
        let mut scan = UsageScan::default();
        scan.push(b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"total_tokens\":11}}}\n\n");
        assert_eq!(scan.finish(), Some(11));
    }

    #[test]
    fn an_answer_with_no_usage_counts_the_request_and_no_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Hand::new(DEC_18, 0);
        let meter = Meter::new(dir.path());
        meter.admit("openai", ONE, &clock).unwrap();
        if let Some(tokens) = tokens_in_body(br#"{"choices":[]}"#) {
            meter.add_tokens("openai", tokens, &clock).unwrap();
        }
        let usage = meter.usage("openai", ONE, &clock);
        assert_eq!((usage.requests_today, usage.tokens_today), (1, 0));
    }

    #[test]
    fn a_stream_with_no_usage_counts_no_tokens() {
        let mut scan = UsageScan::default();
        scan.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"usage\"}}]}\n\ndata: [DONE]\n\n");
        assert_eq!(scan.finish(), None);
        // A line too long to read is skipped, and the next one read.
        let mut scan = UsageScan::default();
        scan.push(b"data: ");
        scan.push(&vec![b'x'; MAX_LINE_BYTES]);
        scan.push(b"usage\ndata: {\"usage\":{\"total_tokens\":2}}\n");
        assert_eq!(scan.finish(), Some(2));
    }
}
