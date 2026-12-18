//! When the phone syncs with the Mac. The Mac never calls the phone, so the
//! phone syncs at launch, when it comes to the front, every five minutes
//! while in front, right after pairing, and when the person asks. Leaving the
//! front also syncs, in a background task (`app::sync::run_leaving`).

use std::time::{Duration, Instant};

/// Time between syncs while the app is in front.
pub const PERIOD: Duration = Duration::from_secs(5 * 60);
/// Coming to the front again this soon after a sync does not sync again.
const FOREGROUND_GAP: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Launch,
    Foreground,
    Periodic,
    Paired,
    Manual,
}

#[derive(Debug, Default)]
pub struct Schedule {
    last_attempt: Option<Instant>,
}

impl Schedule {
    /// Whether to sync now; when it says yes, it counts as an attempt.
    pub fn should_run(
        &mut self,
        trigger: Trigger,
        now: Instant,
        paired: bool,
        enabled: bool,
        foreground: bool,
    ) -> bool {
        if !paired || !enabled {
            return false;
        }
        let since = self
            .last_attempt
            .map(|at| now.saturating_duration_since(at));
        let due = match trigger {
            Trigger::Launch | Trigger::Paired | Trigger::Manual => true,
            Trigger::Foreground => since.is_none_or(|gap| gap >= FOREGROUND_GAP),
            // A timer wakes a little early or late; one second of slack keeps
            // a five-minute rhythm from slipping to ten.
            Trigger::Periodic => {
                foreground && since.is_none_or(|gap| gap + Duration::from_secs(1) >= PERIOD)
            }
        };
        if due {
            self.last_attempt = Some(now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_cases() {
        let s = Duration::from_secs;
        // (name, trigger, seconds since the last attempt, paired, enabled, foreground, runs)
        let cases = [
            (
                "unpaired never syncs",
                Trigger::Manual,
                None,
                false,
                true,
                true,
                false,
            ),
            (
                "turned off never syncs",
                Trigger::Launch,
                None,
                true,
                false,
                true,
                false,
            ),
            (
                "launch syncs",
                Trigger::Launch,
                Some(1),
                true,
                true,
                true,
                true,
            ),
            (
                "pairing syncs",
                Trigger::Paired,
                Some(1),
                true,
                true,
                true,
                true,
            ),
            (
                "asking syncs",
                Trigger::Manual,
                Some(1),
                true,
                true,
                true,
                true,
            ),
            (
                "front right after a sync waits",
                Trigger::Foreground,
                Some(5),
                true,
                true,
                true,
                false,
            ),
            (
                "front later syncs",
                Trigger::Foreground,
                Some(31),
                true,
                true,
                true,
                true,
            ),
            (
                "first front syncs",
                Trigger::Foreground,
                None,
                true,
                true,
                true,
                true,
            ),
            (
                "timer in front syncs",
                Trigger::Periodic,
                Some(300),
                true,
                true,
                true,
                true,
            ),
            (
                "timer a bit early syncs",
                Trigger::Periodic,
                Some(299),
                true,
                true,
                true,
                true,
            ),
            (
                "timer too early waits",
                Trigger::Periodic,
                Some(120),
                true,
                true,
                true,
                false,
            ),
            (
                "timer in back waits",
                Trigger::Periodic,
                Some(900),
                true,
                true,
                false,
                false,
            ),
        ];
        let base = Instant::now();
        for (name, trigger, since, paired, enabled, foreground, runs) in cases {
            let mut schedule = Schedule::default();
            let now = base + s(3600);
            if let Some(since) = since {
                schedule.last_attempt = Some(now - s(since));
            }
            let got = schedule.should_run(trigger, now, paired, enabled, foreground);
            assert_eq!(got, runs, "{name}");
            assert_eq!(
                schedule.last_attempt == Some(now),
                runs,
                "{name}: attempt kept"
            );
        }
    }
}
