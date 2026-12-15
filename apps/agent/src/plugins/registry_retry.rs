//! When the agent tries the registry again by itself.
//!
//! A refresh that could not reach the registry ([`Refresh::Offline`]: no
//! network, a 5xx, a timeout) or whose documents were refused leaves the
//! verified state as it was. While that state is not usable for installs
//! (never verified, or stale) the agent tries again in the background on
//! the plugin worker, after [`SCHEDULE`]: 5 s, 15 s, 1 min, 3 min, then
//! every 5 min, each plus up to [`JITTER_PERCENT`] % (never less), so
//! agents that lost the network together do not come back together. The
//! first successful refresh ends it, whoever asked for it; a refresh that
//! fails again (a manual one too) moves to the next step. While the
//! verified state is fresh nothing is retried: it stays usable, and the
//! next refresh happens on demand as before.
//!
//! A retry is the same [`super::registry::Registry::refresh`] as every
//! other: the same documents, verification and trust rules. Only when it
//! runs is decided here.
//!
//! [`Refresh::Offline`]: deckpilot_plugin_registry::Refresh::Offline

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

/// The waits before each retry; the last one repeats.
pub(super) const SCHEDULE: [Duration; 5] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(60),
    Duration::from_secs(180),
    Duration::from_secs(300),
];
/// At most this much (in percent of the wait) is added to each wait.
pub(super) const JITTER_PERCENT: u32 = 10;

/// The retry schedule (feature `test-hooks`): comma-separated waits in
/// milliseconds, the last one repeating, without jitter (`300,600,1200`).
#[cfg(feature = "test-hooks")]
pub const TEST_RETRY_ENV: &str = "DECKPILOT_TEST_REGISTRY_RETRY_MS";

/// The waits between attempts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Backoff {
    /// Never empty; the last wait repeats.
    waits: Vec<Duration>,
    jitter: bool,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            waits: SCHEDULE.to_vec(),
            jitter: true,
        }
    }
}

impl Backoff {
    /// Fixed waits without jitter; `None` for no waits.
    pub fn fixed(waits: Vec<Duration>) -> Option<Self> {
        (!waits.is_empty()).then_some(Self {
            waits,
            jitter: false,
        })
    }

    /// The agent's schedule: [`SCHEDULE`], or (feature `test-hooks`) the
    /// one `DECKPILOT_TEST_REGISTRY_RETRY_MS` names.
    pub fn configured() -> Self {
        #[cfg(feature = "test-hooks")]
        if let Ok(text) = std::env::var(TEST_RETRY_ENV) {
            let waits: Option<Vec<Duration>> = text
                .split(',')
                .map(|part| part.trim().parse().ok().map(Duration::from_millis))
                .collect();
            if let Some(backoff) = waits.and_then(Self::fixed) {
                return backoff;
            }
            tracing::warn!(%text, "{TEST_RETRY_ENV} is not a list of milliseconds");
        }
        Self::default()
    }

    /// The wait after `failures` failed attempts in a row (at least one),
    /// before jitter.
    pub fn base(&self, failures: u32) -> Duration {
        let step = usize::try_from(failures.saturating_sub(1)).unwrap_or(usize::MAX);
        self.waits
            .get(step)
            .or_else(|| self.waits.last())
            .copied()
            .unwrap_or(SCHEDULE[0])
    }

    /// The wait after `failures` failed attempts, with `random` choosing
    /// the jitter: `base` plus at most [`JITTER_PERCENT`] % of it.
    pub fn wait(&self, failures: u32, random: u64) -> Duration {
        let base = self.base(failures);
        if !self.jitter {
            return base;
        }
        let most =
            u64::try_from(base.as_millis() * u128::from(JITTER_PERCENT) / 100).unwrap_or(u64::MAX);
        base + Duration::from_millis(random % most.saturating_add(1))
    }
}

/// Random bits for the jitter (none if the system has none to give).
fn random() -> u64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0;
    }
    u64::from_le_bytes(bytes)
}

/// The next background attempt, if one is due.
#[derive(Debug)]
pub(super) struct Retry {
    backoff: Backoff,
    /// Failed refreshes in a row while the state was not usable.
    failures: u32,
    /// When the next attempt is due (monotonic clock only, so a sleep or
    /// a clock change never makes it look past or far away).
    next: Option<Instant>,
}

impl Retry {
    pub fn new(backoff: Backoff) -> Self {
        Self {
            backoff,
            failures: 0,
            next: None,
        }
    }

    /// After a refresh: with `needed` (it failed and the verified state is
    /// not usable) the next attempt is planned one more step out from
    /// `now`, and its wait returned; otherwise nothing is planned and the
    /// steps start over.
    pub fn after_refresh(&mut self, needed: bool, now: Instant) -> Option<Duration> {
        if !needed {
            self.failures = 0;
            self.next = None;
            return None;
        }
        self.failures = self.failures.saturating_add(1);
        let wait = self.backoff.wait(self.failures, random());
        self.next = Some(now + wait);
        Some(wait)
    }

    /// A refresh starts: nothing is planned until it ends
    /// ([`Self::after_refresh`]), so one that never ends (a panic) cannot
    /// leave an attempt due over and over.
    pub fn started(&mut self) {
        self.next = None;
    }

    /// Failed refreshes in a row so far.
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Whether the waits have reached the last (repeating) step.
    pub fn at_cap(&self) -> bool {
        usize::try_from(self.failures).unwrap_or(usize::MAX) >= self.backoff.waits.len()
    }

    /// When the next attempt is due (monotonic clock).
    pub fn due(&self) -> Option<Instant> {
        self.next
    }

    /// When the next attempt is due, for people (`nextAttempt`): `wall` is
    /// the time now and `now` the same moment on the monotonic clock. A
    /// due attempt is now.
    pub fn next_attempt(&self, now: Instant, wall: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let wait = self.next?.saturating_duration_since(now);
        Some(wall + chrono::Duration::from_std(wait).unwrap_or(chrono::Duration::zero()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn the_schedule_grows_then_stays_at_five_minutes() {
        let backoff = Backoff::default();
        let waits: Vec<Duration> = (1..=8).map(|n| backoff.base(n)).collect();
        assert_eq!(
            waits,
            [5, 15, 60, 180, 300, 300, 300, 300].map(secs).to_vec()
        );
        // Zero failures counts as the first; huge counts stay capped.
        assert_eq!(backoff.base(0), secs(5));
        assert_eq!(backoff.base(u32::MAX), secs(300));
    }

    #[test]
    fn jitter_only_adds_up_to_ten_percent() {
        let backoff = Backoff::default();
        for failures in 1..=6 {
            let base = backoff.base(failures);
            let most = base + base / 10;
            for random in [0, 1, 499, 500, 1_000_000_007, u64::MAX] {
                let wait = backoff.wait(failures, random);
                assert!(wait >= base && wait <= most, "{failures}: {wait:?}");
            }
        }
        assert_eq!(backoff.wait(1, 0), secs(5));
        assert_eq!(backoff.wait(1, 500), Duration::from_millis(5500));
    }

    #[test]
    fn fixed_waits_have_no_jitter_and_repeat_the_last() {
        let backoff =
            Backoff::fixed(vec![Duration::from_millis(300), Duration::from_millis(600)]).unwrap();
        assert_eq!(backoff.wait(1, u64::MAX), Duration::from_millis(300));
        assert_eq!(backoff.wait(2, 12345), Duration::from_millis(600));
        assert_eq!(backoff.wait(9, 12345), Duration::from_millis(600));
        assert!(Backoff::fixed(Vec::new()).is_none());
    }

    #[test]
    fn a_retry_is_planned_while_needed_and_cleared_by_success() {
        let mut retry = Retry::new(Backoff::fixed(vec![secs(5), secs(15), secs(60)]).unwrap());
        let (now, wall) = (Instant::now(), Utc::now());
        assert_eq!(retry.due(), None);
        assert_eq!(retry.after_refresh(true, now), Some(secs(5)));
        assert_eq!(retry.due(), Some(now + secs(5)));
        assert_eq!(
            retry.next_attempt(now, wall),
            Some(wall + chrono::Duration::seconds(5))
        );
        // Read later (or after a sleep): from the monotonic due, never past.
        assert_eq!(
            retry.next_attempt(now + secs(2), wall),
            Some(wall + chrono::Duration::seconds(3))
        );
        assert_eq!(retry.next_attempt(now + secs(9), wall), Some(wall));
        // A refresh in progress has nothing planned; its end plans again.
        retry.started();
        assert_eq!(retry.due(), None);
        assert!(!retry.at_cap());
        assert_eq!(retry.after_refresh(true, now), Some(secs(15)));
        assert_eq!(retry.after_refresh(true, now), Some(secs(60)));
        assert!(retry.at_cap());
        assert_eq!(retry.after_refresh(true, now), Some(secs(60)));
        assert_eq!(retry.failures(), 4);
        // Verified (or usable again): nothing planned, the steps restart.
        assert_eq!(retry.after_refresh(false, now), None);
        assert_eq!(
            (retry.due(), retry.next_attempt(now, wall), retry.failures()),
            (None, None, 0)
        );
        assert!(!retry.at_cap());
        assert_eq!(retry.after_refresh(true, now), Some(secs(5)));
    }
}
