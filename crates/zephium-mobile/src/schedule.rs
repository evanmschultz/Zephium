//! When the phone syncs with the Mac. The Mac never calls the phone, so the
//! phone syncs at launch, when it comes to the front, every minute while in
//! front, right after pairing, and when the person asks. Leaving the front
//! also syncs, in a background task (`app::sync::run_leaving`). A change to
//! the library or to this device's open tabs syncs them alone two seconds
//! later ([`Trigger::Changed`]), so other devices see it soon.

use std::time::{Duration, Instant};

/// Time between syncs while the app is in front.
pub const PERIOD: Duration = Duration::from_secs(60);
/// Coming to the front again this soon after a sync does not sync again.
const FOREGROUND_GAP: Duration = Duration::from_secs(30);
/// A change syncs this long after the last change, so a burst goes as one.
pub const CHANGE_DELAY: Duration = Duration::from_secs(2);
/// A change waits at most this long, however long the burst goes on.
pub const CHANGE_MAX_DELAY: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Launch,
    Foreground,
    Periodic,
    Paired,
    Manual,
    /// The library or this device's open tabs changed.
    Changed,
}

/// What one run syncs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// History, then the library and open tabs.
    Full,
    /// The library and open tabs only.
    State,
}

impl Trigger {
    pub fn scope(self) -> Scope {
        match self {
            Self::Changed => Scope::State,
            _ => Scope::Full,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingChange {
    first: Instant,
    last: Instant,
}

impl PendingChange {
    fn due(self) -> Instant {
        (self.last + CHANGE_DELAY).min(self.first + CHANGE_MAX_DELAY)
    }
}

#[derive(Debug, Default)]
pub struct Schedule {
    last_attempt: Option<Instant>,
    change: Option<PendingChange>,
}

impl Schedule {
    /// Notes a change that other devices should see soon.
    pub fn changed(&mut self, now: Instant) {
        self.change = Some(match self.change {
            Some(pending) => PendingChange {
                first: pending.first,
                last: now.max(pending.last),
            },
            None => PendingChange {
                first: now,
                last: now,
            },
        });
    }

    /// When the noted change is due to sync.
    pub fn change_due(&self) -> Option<Instant> {
        self.change.map(PendingChange::due)
    }

    /// What is due now, if anything, when the worker wakes on its own.
    pub fn due(&self, now: Instant, foreground: bool) -> Option<Trigger> {
        if self.change_due().is_some_and(|due| due <= now) {
            return Some(Trigger::Changed);
        }
        let period_due = self
            .last_attempt
            .is_none_or(|at| now.saturating_duration_since(at) + Duration::from_secs(1) >= PERIOD);
        (foreground && period_due).then_some(Trigger::Periodic)
    }

    /// How long the worker may wait for a trigger before something is due.
    pub fn wait(&self, now: Instant, foreground: bool) -> Duration {
        let period = match (foreground, self.last_attempt) {
            (true, Some(at)) => (at + PERIOD).saturating_duration_since(now),
            _ => PERIOD,
        };
        self.change_due()
            .map_or(period, |due| due.saturating_duration_since(now).min(period))
    }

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
            // A change noted now cannot go; pairing or turning sync on
            // starts a run that carries everything.
            self.change = None;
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
            Trigger::Changed => self.change_due().is_some_and(|due| due <= now),
        };
        if due {
            self.last_attempt = Some(now);
            // This run carries every change noted up to now.
            if self.change.is_some_and(|pending| pending.last <= now) {
                self.change = None;
            }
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
                Some(60),
                true,
                true,
                true,
                true,
            ),
            (
                "timer a bit early syncs",
                Trigger::Periodic,
                Some(59),
                true,
                true,
                true,
                true,
            ),
            (
                "timer too early waits",
                Trigger::Periodic,
                Some(30),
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

    #[test]
    fn a_change_syncs_two_seconds_after_the_last_one_and_never_waits_past_ten() {
        let s = Duration::from_secs;
        let base = Instant::now();
        let mut schedule = Schedule::default();
        assert_eq!(schedule.due(base, true), Some(Trigger::Periodic));
        assert!(schedule.should_run(Trigger::Launch, base, true, true, true));
        assert_eq!(schedule.due(base, true), None);

        schedule.changed(base + s(1));
        assert_eq!(schedule.change_due(), Some(base + s(3)));
        assert_eq!(schedule.wait(base + s(1), true), s(2));
        assert!(
            !schedule.should_run(Trigger::Changed, base + s(2), true, true, true),
            "too soon"
        );
        // A burst: each change pushes it out, up to ten seconds after the first.
        for at in 2..12 {
            schedule.changed(base + s(at));
        }
        assert_eq!(schedule.change_due(), Some(base + s(11)));
        assert_eq!(schedule.due(base + s(11), false), Some(Trigger::Changed));
        assert!(schedule.should_run(Trigger::Changed, base + s(11), true, true, false));
        assert_eq!(schedule.change_due(), None, "the run carried it");
        assert!(
            !schedule.should_run(Trigger::Changed, base + s(20), true, true, true),
            "nothing left"
        );
        assert_eq!(Trigger::Changed.scope(), Scope::State);
        assert_eq!(Trigger::Periodic.scope(), Scope::Full);
    }

    #[test]
    fn any_run_carries_a_pending_change_and_unpaired_changes_never_sync() {
        let s = Duration::from_secs;
        let base = Instant::now();
        let mut schedule = Schedule::default();
        schedule.changed(base);
        assert!(!schedule.should_run(Trigger::Changed, base + s(5), false, true, true));
        assert_eq!(
            schedule.change_due(),
            None,
            "nothing can go, so nothing waits"
        );
        schedule.changed(base);
        assert!(!schedule.should_run(Trigger::Changed, base + s(5), true, false, true));
        assert!(schedule.should_run(Trigger::Manual, base + s(1), true, true, true));
        assert_eq!(schedule.change_due(), None);
        // A change made after the run started waits for the next one.
        schedule.changed(base + s(9));
        assert!(schedule.should_run(Trigger::Manual, base + s(8), true, true, true));
        assert_eq!(schedule.change_due(), Some(base + s(11)));
    }

    #[test]
    fn the_worker_waits_for_the_period_or_the_change_whichever_is_first() {
        let s = Duration::from_secs;
        let base = Instant::now();
        let mut schedule = Schedule::default();
        assert_eq!(schedule.wait(base, false), PERIOD);
        assert!(schedule.should_run(Trigger::Launch, base, true, true, true));
        assert_eq!(schedule.wait(base + s(15), true), s(45));
        assert_eq!(schedule.wait(base + s(15), false), PERIOD, "in back");
        schedule.changed(base + s(20));
        assert_eq!(schedule.wait(base + s(20), true), s(2));
        assert_eq!(schedule.wait(base + s(30), true), Duration::ZERO, "overdue");
        assert_eq!(schedule.due(base + s(61), true), Some(Trigger::Changed));
    }
}
