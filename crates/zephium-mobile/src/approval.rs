//! A pairing that waits for the Mac's approval. After the person taps Pair,
//! the phone asks the Mac to link with a random share of its own; the Mac
//! answers with a random value, and both show the same six-digit code
//! ([`zephium_sync::auth::pairing_code`]). The person checks the codes match
//! and approves on the Mac. Until then the phone keeps its pairing here,
//! never as the device's pairing, and asks again with a growing pause. Once
//! approved it keeps the link with the key both sides derived, and syncs.
//! Once the Mac answered, only the Mac's own refusal ends the pairing: the
//! owner may approve while the phone is locked or offline, so the phone keeps
//! asking, also past the deadline, until the Mac says yes or no. A person who
//! cancels on the phone withdraws the request ([`withdraw`]).
//!
//! The network sits behind [`Mac`], so every step is tested here with a
//! hand-written fake.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zephium_sync::auth;
use zephium_sync::client::{self, Asked, PairingLink, SyncError};
use zephium_sync::sidecar::LINK_TTL_SECS;

use crate::contract::{PairingStage, PairingStatus};
use crate::pairing;

/// Pauses between asks while the owner decides, in seconds; the last repeats.
const POLL_SECONDS: [u64; 7] = [1, 1, 2, 2, 3, 3, 5];
/// Past the Mac's own ten minutes, a phone that never heard the Mac's
/// answer stops asking after this.
const SLACK_SECS: i64 = 30;

pub const ASKING: &str = "Asking your Mac…";

/// A pairing the person confirmed and the Mac has not approved yet. It is
/// kept in its own file (mode 0600): the link carries the code's secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPairing {
    /// The scanned `zephium-sync://pair?...` link.
    pub link: String,
    /// This phone's random share ([`client::new_share`]).
    pub share: String,
    /// The Mac's value, once it answered.
    #[serde(default)]
    pub value: Option<String>,
    /// When the Mac stops waiting, as it said.
    #[serde(default)]
    pub expires_at: Option<i64>,
    /// When the person tapped Pair, in Unix seconds.
    pub started_at: i64,
}

impl fmt::Debug for PendingPairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingPairing")
            .field("link", &"<redacted>")
            .field("value", &self.value.is_some())
            .field("expires_at", &self.expires_at)
            .field("started_at", &self.started_at)
            .finish_non_exhaustive()
    }
}

impl PendingPairing {
    /// A new pairing for `link`, with a fresh share.
    pub fn new(link: &PairingLink, now: i64) -> Result<Self, String> {
        Ok(Self {
            link: link.to_link_string().as_str().to_owned(),
            share: client::new_share().map_err(|error| error.to_string())?,
            value: None,
            expires_at: None,
            started_at: now,
        })
    }

    /// The scanned link, if it still reads.
    pub fn scanned(&self) -> Option<PairingLink> {
        PairingLink::parse(&self.link).ok()
    }

    /// The last moment this pairing can still be approved.
    fn deadline(&self) -> i64 {
        self.expires_at
            .unwrap_or_else(|| self.started_at.saturating_add(LINK_TTL_SECS))
            .saturating_add(SLACK_SECS)
    }

    /// The code this phone shows, once the Mac answered.
    pub fn code(&self) -> Option<String> {
        let value = self.value.as_deref()?;
        let link = self.scanned()?;
        Some(auth::spaced_code(&link.pairing_code(&self.share, value)))
    }
}

/// The Mac, as the approval steps reach it.
pub trait Mac {
    /// Asks to link with `share`, signed with the code's secret.
    fn ask(&self, link: &PairingLink, share: &str) -> Result<Asked, SyncError>;
    /// Asks whether the device is approved, signed with its new key.
    fn hello(&self, link: &PairingLink) -> Result<(), SyncError>;
    /// Withdraws the request, signed with `link`'s key.
    fn withdraw(&self, link: &PairingLink) -> Result<(), SyncError>;
}

/// The Mac over the tailnet.
pub struct Tailnet {
    /// What this device is, such as "iPhone", so the Mac can say so.
    pub model: Option<String>,
}

impl Mac for Tailnet {
    fn ask(&self, link: &PairingLink, share: &str) -> Result<Asked, SyncError> {
        client::ask_to_link(link, share, self.model.as_deref())
    }

    fn hello(&self, link: &PairingLink) -> Result<(), SyncError> {
        client::hello(link).map(|_| ())
    }

    fn withdraw(&self, link: &PairingLink) -> Result<(), SyncError> {
        client::withdraw_link(link)
    }
}

/// Why a pairing stopped without being approved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The Mac rejected the device (or removed it) before approving it.
    Rejected,
    /// Nobody approved it within ten minutes.
    Expired,
    /// The code no longer works: withdrawn, expired or used up.
    CodeGone,
    /// Another device asked with the same code first.
    CodeUsed,
    /// The pairing cannot go on, for this reason.
    Broken(String),
}

/// Where one step left the pairing.
#[derive(Debug)]
pub enum Step {
    /// The owner has not approved yet. `code` is none until the Mac
    /// answered; `problem` says why this ask did not reach it.
    Waiting {
        code: Option<String>,
        problem: Option<String>,
    },
    /// Approved: keep this link, with the device's new key, and sync.
    Approved(PairingLink),
    Ended(Ended),
}

/// One ask of the Mac. The caller keeps `pending` (it learns the Mac's
/// value here) and asks again after [`poll_delay`] while it waits.
pub fn step(pending: &mut PendingPairing, mac: &dyn Mac, now: i64) -> Step {
    let Some(link) = pending.scanned() else {
        return Step::Ended(Ended::Broken("the pairing link no longer reads".into()));
    };
    let late = now > pending.deadline();
    let Some(value) = pending.value.clone() else {
        if late {
            return Step::Ended(Ended::CodeGone);
        }
        return match mac.ask(&link, &pending.share) {
            Ok(asked) => {
                pending.value = Some(asked.value);
                pending.expires_at = asked.expires_at;
                Step::Waiting {
                    code: pending.code(),
                    problem: None,
                }
            }
            Err(SyncError::CodeUsed) => Step::Ended(Ended::CodeUsed),
            Err(SyncError::Unauthorized) => Step::Ended(Ended::CodeGone),
            Err(error) => Step::Waiting {
                code: None,
                problem: Some(error.to_string()),
            },
        };
    };
    let linked = link.linked(&pending.share, &value);
    let code = pending.code();
    // The Mac may have approved it: only the Mac's own refusal ends it here.
    // An unapproved request the Mac drops at its deadline, and says so.
    match mac.hello(&linked) {
        Ok(()) => Step::Approved(linked),
        Err(SyncError::NotApproved { .. }) => Step::Waiting {
            code,
            problem: None,
        },
        // The request is gone from the Mac: past its time it expired,
        // before it someone rejected or removed it.
        Err(SyncError::Unauthorized) => {
            Step::Ended(if now >= pending.expires_at.unwrap_or(i64::MAX) {
                Ended::Expired
            } else {
                Ended::Rejected
            })
        }
        Err(error) => Step::Waiting {
            code,
            problem: Some(error.to_string()),
        },
    }
}

/// Tells the Mac the person cancelled, so the owner cannot approve a device
/// that no longer waits. Signed with the key the request made once the Mac
/// answered, else with the code's secret. One try: a request it misses the
/// Mac drops at its deadline.
pub fn withdraw(pending: &PendingPairing, mac: &dyn Mac) -> Result<(), SyncError> {
    let link = pending.scanned().ok_or(SyncError::Protocol)?;
    match pending.value.as_deref() {
        Some(value) => mac.withdraw(&link.linked(&pending.share, value)),
        None => mac.withdraw(&link),
    }
}

/// The pause before ask number `attempt` (from 0).
pub fn poll_delay(attempt: u32) -> Duration {
    let at = usize::try_from(attempt)
        .unwrap_or(usize::MAX)
        .min(POLL_SECONDS.len() - 1);
    Duration::from_secs(POLL_SECONDS[at])
}

/// "Check that your Mac shows 472 915, then click Approve on the Mac."
pub fn waiting_message(code: &str) -> String {
    format!("Check that your Mac shows {code}, then click Approve on the Mac.")
}

/// What the person reads once a pairing stopped; the pairing is forgotten.
pub fn ended_message(ended: &Ended) -> String {
    match ended {
        Ended::Rejected => {
            "Your Mac did not approve this pairing. To try again, show a new code on your Mac."
                .into()
        }
        Ended::Expired => {
            "Nobody approved this pairing on your Mac within ten minutes. Show a new code on your Mac and scan it again.".into()
        }
        Ended::CodeGone => {
            "This code no longer works. Show a new code on your Mac and scan it again.".into()
        }
        Ended::CodeUsed => {
            "Another device already used this code, so this pairing did not go through. Show a new code on your Mac and scan it again.".into()
        }
        Ended::Broken(reason) => format!("This pairing did not go through: {reason}."),
    }
}

/// What Settings shows for a pairing at `step`.
pub fn status(link: &PairingLink, step: &Step) -> Option<PairingStatus> {
    let mac_name = pairing::mac_name(link);
    Some(match step {
        Step::Waiting {
            code: Some(code),
            problem,
        } => PairingStatus {
            stage: PairingStage::Waiting,
            mac_name,
            message: waiting_message(code),
            code: Some(code.clone()),
            problem: problem.clone(),
        },
        Step::Waiting {
            code: None,
            problem,
        } => PairingStatus {
            stage: PairingStage::Asking,
            mac_name,
            message: ASKING.into(),
            code: None,
            problem: problem.clone(),
        },
        Step::Ended(ended) => PairingStatus {
            stage: PairingStage::Ended,
            mac_name,
            message: ended_message(ended),
            code: None,
            problem: None,
        },
        Step::Approved(_) => return None,
    })
}

/// What Settings shows the moment the person tapped Pair.
pub fn asking_status(link: &PairingLink) -> PairingStatus {
    PairingStatus {
        stage: PairingStage::Asking,
        mac_name: pairing::mac_name(link),
        message: ASKING.into(),
        code: None,
        problem: None,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const SECRET: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc";

    fn link() -> PairingLink {
        PairingLink::parse(&format!(
            "zephium-sync://pair?v=1&mac=m1&device=device-1&host=studio.tail1.ts.net&ips=100.64.0.7&port=47821&secret={SECRET}"
        ))
        .unwrap()
    }

    fn pending() -> PendingPairing {
        PendingPairing {
            link: link().to_link_string().as_str().to_owned(),
            share: auth::b64(&[1u8; auth::SHARE_BYTES]),
            value: None,
            expires_at: None,
            started_at: 1_000,
        }
    }

    /// The Mac's answers, one per ask, and the links it was asked with.
    #[derive(Default)]
    struct FakeMac {
        asks: RefCell<Vec<Result<Asked, SyncError>>>,
        hellos: RefCell<Vec<Result<(), SyncError>>>,
        withdrawn: RefCell<Vec<String>>,
        signed_with: RefCell<Vec<String>>,
    }

    impl Mac for FakeMac {
        fn ask(&self, link: &PairingLink, _share: &str) -> Result<Asked, SyncError> {
            self.signed_with
                .borrow_mut()
                .push(link.to_link_string().as_str().to_owned());
            self.asks.borrow_mut().remove(0)
        }

        fn hello(&self, link: &PairingLink) -> Result<(), SyncError> {
            self.signed_with
                .borrow_mut()
                .push(link.to_link_string().as_str().to_owned());
            self.hellos.borrow_mut().remove(0)
        }

        fn withdraw(&self, link: &PairingLink) -> Result<(), SyncError> {
            self.withdrawn
                .borrow_mut()
                .push(link.to_link_string().as_str().to_owned());
            Ok(())
        }
    }

    fn not_approved() -> SyncError {
        SyncError::NotApproved {
            value: None,
            expires_at: None,
        }
    }

    /// The same vector as `zephium_sync::auth`'s test, computed apart (Python
    /// `hmac`), so the phone and the Mac can never drift.
    #[test]
    fn the_code_matches_the_known_answer() {
        let mut known = pending();
        known.value = Some(auth::b64(&[2u8; auth::SHARE_BYTES]));
        assert_eq!(known.share, "AQEBAQEBAQEBAQEBAQEBAQ");
        assert_eq!(known.code().as_deref(), Some("048 109"));
        assert_eq!(
            auth::pairing_code(
                &[7u8; 32],
                "device-1",
                &known.share,
                "AgICAgICAgICAgICAgICAg"
            ),
            "048109"
        );
    }

    #[test]
    fn a_pairing_asks_shows_its_code_waits_and_is_approved() {
        let mac = FakeMac::default();
        let value = auth::b64(&[2u8; auth::SHARE_BYTES]);
        mac.asks.borrow_mut().push(Ok(Asked {
            value: value.clone(),
            expires_at: Some(1_700),
        }));
        mac.hellos
            .borrow_mut()
            .extend([Err(not_approved()), Ok(())]);
        let mut kept = pending();

        let Step::Waiting {
            code: Some(code),
            problem: None,
        } = step(&mut kept, &mac, 1_010)
        else {
            panic!("not waiting with a code");
        };
        assert_eq!(code, "048 109");
        assert_eq!(kept.value.as_deref(), Some(value.as_str()));
        assert_eq!(kept.expires_at, Some(1_700));
        let shown = status(
            &link(),
            &Step::Waiting {
                code: Some(code.clone()),
                problem: None,
            },
        )
        .unwrap();
        assert_eq!(shown.stage, PairingStage::Waiting);
        assert_eq!(
            shown.message,
            "Check that your Mac shows 048 109, then click Approve on the Mac."
        );

        assert!(matches!(
            step(&mut kept, &mac, 1_020),
            Step::Waiting {
                code: Some(_),
                problem: None
            }
        ));
        let Step::Approved(linked) = step(&mut kept, &mac, 1_030) else {
            panic!("not approved");
        };
        assert_eq!(linked.device_id, "device-1");
        // It asked with the code's secret, then with the new key only.
        let signed = mac.signed_with.borrow();
        assert_eq!(signed[0], kept.link);
        assert!(signed[1..].iter().all(|text| text.as_str() != kept.link));
        assert_eq!(signed[2], linked.to_link_string().as_str());
        assert!(status(&link(), &Step::Approved(linked)).is_none());
    }

    #[test]
    fn a_pairing_ends_when_rejected_expired_or_used_and_says_so() {
        let ask = |result: Result<Asked, SyncError>, now: i64| {
            let mac = FakeMac::default();
            mac.asks.borrow_mut().push(result);
            step(&mut pending(), &mac, now)
        };
        let asked = || {
            let mut kept = pending();
            kept.value = Some(auth::b64(&[2u8; auth::SHARE_BYTES]));
            kept.expires_at = Some(1_700);
            kept
        };
        let hello = |result: Result<(), SyncError>, now: i64| {
            let mac = FakeMac::default();
            mac.hellos.borrow_mut().push(result);
            step(&mut asked(), &mac, now)
        };
        let ended = |step: Step| match step {
            Step::Ended(ended) => Some(ended),
            _ => None,
        };
        let cases = [
            (
                "another device used the code",
                ended(ask(Err(SyncError::CodeUsed), 1_010)),
                Some(Ended::CodeUsed),
            ),
            (
                "the code was withdrawn",
                ended(ask(Err(SyncError::Unauthorized), 1_010)),
                Some(Ended::CodeGone),
            ),
            (
                "rejected while waiting",
                ended(hello(Err(SyncError::Unauthorized), 1_100)),
                Some(Ended::Rejected),
            ),
            (
                "gone past its time",
                ended(hello(Err(SyncError::Unauthorized), 1_700)),
                Some(Ended::Expired),
            ),
            // The Mac still holds it (its clock may differ): keep asking.
            (
                "still unapproved past its time",
                ended(hello(Err(not_approved()), 1_731)),
                None,
            ),
            // Locked or offline past the deadline while the owner approved:
            // the phone must not forget a pairing the Mac kept.
            (
                "unreachable past its time",
                ended(hello(Err(SyncError::Unreachable), 1_731)),
                None,
            ),
            (
                "the Mac failed past its time",
                ended(hello(Err(SyncError::MacFailed(500)), 1_000_000)),
                None,
            ),
            (
                "unreachable in time keeps waiting",
                ended(hello(Err(SyncError::Unreachable), 1_100)),
                None,
            ),
        ];
        for (name, got, want) in cases {
            assert_eq!(got, want, "{name}");
        }
        // A code never answered stops after the Mac's ten minutes.
        let mac = FakeMac::default();
        assert_eq!(
            ended(step(
                &mut pending(),
                &mac,
                1_000 + LINK_TTL_SECS + SLACK_SECS + 1
            )),
            Some(Ended::CodeGone)
        );
        for ended in [
            Ended::Rejected,
            Ended::Expired,
            Ended::CodeGone,
            Ended::CodeUsed,
        ] {
            // Words about this pairing only: an earlier pairing may still sync.
            let message = ended_message(&ended);
            assert!(!message.contains("not paired"), "{message}");
            let shown = status(&link(), &Step::Ended(ended)).unwrap();
            assert_eq!(shown.stage, PairingStage::Ended);
        }
    }

    #[test]
    fn a_phone_woken_past_its_deadline_offline_keeps_the_pairing_the_mac_approved() {
        let mac = FakeMac::default();
        mac.hellos
            .borrow_mut()
            .extend([Err(SyncError::Unreachable), Ok(())]);
        let mut kept = pending();
        kept.value = Some(auth::b64(&[2u8; auth::SHARE_BYTES]));
        kept.expires_at = Some(1_700);
        let late = kept.deadline() + 3_600;
        let Step::Waiting {
            code: Some(_),
            problem: Some(problem),
        } = step(&mut kept, &mac, late)
        else {
            panic!("the pairing was dropped while the network was down");
        };
        assert_eq!(problem, "Mac not reachable – is Tailscale on?");
        assert!(matches!(step(&mut kept, &mac, late + 5), Step::Approved(_)));
    }

    #[test]
    fn cancel_withdraws_with_the_new_key_once_the_mac_answered_else_the_codes() {
        let mac = FakeMac::default();
        let mut kept = pending();
        withdraw(&kept, &mac).unwrap();
        let value = auth::b64(&[2u8; auth::SHARE_BYTES]);
        kept.value = Some(value.clone());
        withdraw(&kept, &mac).unwrap();
        let withdrawn = mac.withdrawn.borrow();
        assert_eq!(
            withdrawn[0], kept.link,
            "before the answer: the code's secret"
        );
        assert_eq!(
            withdrawn[1],
            link().linked(&kept.share, &value).to_link_string().as_str(),
            "after it: the key the request made"
        );
    }

    #[test]
    fn an_unreachable_mac_keeps_the_pairing_waiting_and_says_why() {
        let mac = FakeMac::default();
        mac.asks.borrow_mut().push(Err(SyncError::Unreachable));
        let mut kept = pending();
        let got = step(&mut kept, &mac, 1_010);
        let shown = status(&link(), &got).unwrap();
        assert_eq!(shown.stage, PairingStage::Asking);
        assert_eq!(shown.message, ASKING);
        assert_eq!(
            shown.problem.as_deref(),
            Some("Mac not reachable – is Tailscale on?")
        );
        assert_eq!(kept.value, None, "nothing learned");
        assert_eq!(shown.mac_name, "studio.tail1.ts.net");
    }

    #[test]
    fn polling_backs_off_to_five_seconds() {
        let waits: Vec<u64> = (0..10).map(|n| poll_delay(n).as_secs()).collect();
        assert_eq!(waits, [1, 1, 2, 2, 3, 3, 5, 5, 5, 5]);
        assert_eq!(poll_delay(u32::MAX).as_secs(), 5);
    }

    #[test]
    fn a_pending_pairing_never_prints_its_link() {
        let printed = format!("{:?}", pending());
        assert!(!printed.contains(SECRET) && !printed.contains("zephium-sync://"));
    }
}
