//! *Meeting ended (manual)* (`deck.meeting-ended`, `docs/calls.md`): the
//! user says the meeting ended, and the agent reports an occurrence of the
//! event `calls.meetingEnded` to the workflows' event triggers
//! ([`Agent::host_event`]).
//!
//! - **The only "meeting ended" reported.** Nothing infers it: no
//!   microphone, call app or timer reports this event.
//! - **A repeated press is the same occurrence.** A press within
//!   [`REPEAT`] of the press that started an occurrence reports that
//!   occurrence again, which the event trigger's de-duplication drops.
//! - The occurrence id is `manual-<ms since the Unix epoch>-<n>` of its
//!   first press (the trigger's `eventId` input), `n` counting this agent's
//!   occurrences, so a clock set back never repeats an id.

use std::time::Duration;

use deckpilot_core::trigger::MEETING_ENDED_SOURCE;

use super::Agent;

/// A press within this time of the press that started the occurrence is
/// the same occurrence.
pub(crate) const REPEAT: Duration = Duration::from_secs(30);

/// The occurrence the last press reported.
#[derive(Debug, Default)]
pub(crate) struct ManualEnds {
    /// Its id, and when its first press was (folder clock).
    last: Option<(String, std::time::Instant)>,
    /// Occurrences reported so far.
    count: u64,
}

impl ManualEnds {
    /// The occurrence a press at `now` reports (`epoch_ms`: the wall
    /// clock, for a new id), and whether it is a new one.
    pub(crate) fn press(&mut self, now: std::time::Instant, epoch_ms: u64) -> (String, bool) {
        if let Some((id, at)) = &self.last
            && now.saturating_duration_since(*at) < REPEAT
        {
            return (id.clone(), false);
        }
        self.count += 1;
        let id = format!("manual-{epoch_ms}-{}", self.count);
        self.last = Some((id.clone(), now));
        (id, true)
    }
}

impl Agent {
    /// *Meeting ended (manual)* pressed: reports `calls.meetingEnded`.
    /// Returns whether it was a new occurrence (not a repeated press).
    pub(super) fn meeting_ended_by_hand(&mut self) -> bool {
        let now = self.runtime.folder_clock();
        let epoch_ms = (self.options.clock)()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let (id, new) = self.manual_ends.press(now, epoch_ms);
        // Through the persisted dedupe (`workflow_trigger_events`) and to
        // the paused runs that wait for it (Wait for Event).
        self.host_event_with(
            MEETING_ENDED_SOURCE,
            &id,
            &std::collections::BTreeMap::new(),
        );
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_within_30_s_is_the_same_occurrence() {
        let t0 = std::time::Instant::now();
        let mut ends = ManualEnds::default();
        assert_eq!(ends.press(t0, 1_000), ("manual-1000-1".into(), true));
        assert_eq!(
            ends.press(t0 + Duration::from_secs(29), 30_000),
            ("manual-1000-1".into(), false)
        );
        assert_eq!(
            ends.press(t0 + REPEAT, 31_000),
            ("manual-31000-2".into(), true)
        );
    }

    /// A wall clock set back to the first occurrence's millisecond never
    /// gives the same id again.
    #[test]
    fn a_clock_set_back_never_repeats_an_id() {
        let t0 = std::time::Instant::now();
        let mut ends = ManualEnds::default();
        let (first, _) = ends.press(t0, 1_000);
        let (again, new) = ends.press(t0 + REPEAT, 1_000);
        assert!(new);
        assert_ne!(first, again);
    }
}
