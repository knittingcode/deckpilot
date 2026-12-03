//! Faces of work session keys (`docs/gestures-and-work-session.md`,
//! section 8.2): a key bound to `Stateful { machine: "workSession" }`
//! shows the session's state, read synchronously from the agent's
//! in-memory [`WorkSessionSnapshot`] while the key is drawn. There is no
//! provider thread and no polling.
//!
//! - **Faces.** Per key state ([`WorkSessionKeyState`], the machine state
//!   refined by failures, expiry and a finished session): a title, a
//!   detail, an indicator, a colour (accent) and an icon (glyph), as in
//!   the table of section 8.2. Texts DeckPilot writes come from the
//!   catalog, so they follow the app's language. The binding's own
//!   appearance (colours, title size and placement, icon) wins; a hint
//!   the key's last gesture left ("Hold to end", …) replaces the detail
//!   line.
//! - **Countdown.** While the confirmation window is open the key shows
//!   "Confirm end" and the whole seconds left, redrawn once a second only
//!   then (the window's own timer, `next_confirmation_wake`).
//! - **Elapsed time.** Transitions redraw by themselves
//!   ([`Agent::work_session_changed`]). The elapsed text is the only thing
//!   that ticks: `h:mm` by default, redrawn at each minute boundary of the
//!   elapsed time, or `h:mm:ss` every second when the profile opts in
//!   (decision D4). The redraw is one deadline in the run loop, kept only
//!   while at least one work session key is shown on a connected device
//!   and the timer runs. It is a wall-clock time, so a computer that slept
//!   or a clock that jumped redraws at once. Only devices that show such a
//!   key are redrawn, and only keys whose face changed are sent.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use deckpilot_core::i18n::{SystemText, TitleSource};
use deckpilot_core::work_session::{WorkSessionKeyState, WorkSessionProblem, WorkSessionSnapshot};
use deckpilot_core::{Accent, Glyph, Indicator, KeyFace};
use deckpilot_device::{ControlId, DeviceId};
use deckpilot_storage::work_sessions::ElapsedFormat;

use super::Agent;

const MINUTE_MS: u64 = 60_000;
const SECOND_MS: u64 = 1000;

/// The work session keys shown on each connected device, and when their
/// elapsed text changes next.
#[derive(Debug, Default)]
pub(super) struct WorkSessionFaces {
    shown: BTreeMap<DeviceId, BTreeSet<ControlId>>,
    /// Wall-clock milliseconds at which the elapsed text drawn last
    /// changes; `None` while the timer stands.
    due_ms: Option<i64>,
}

impl WorkSessionFaces {
    /// Replaces the work session keys shown on `device`.
    pub(super) fn set_shown(&mut self, device: &DeviceId, keys: BTreeSet<ControlId>) {
        if keys.is_empty() {
            self.shown.remove(device);
        } else {
            self.shown.insert(device.clone(), keys);
        }
    }

    pub(super) fn forget_device(&mut self, device: &DeviceId) {
        self.shown.remove(device);
    }

    /// Whether a work session key is shown on any connected device.
    pub(super) fn shows_keys(&self) -> bool {
        !self.shown.is_empty()
    }

    /// When the elapsed text changes next, if a work session key is shown.
    pub(super) fn due_ms(&self) -> Option<i64> {
        if self.shown.is_empty() {
            None
        } else {
            self.due_ms
        }
    }
}

/// How often the elapsed text changes.
fn period_ms(format: ElapsedFormat) -> u64 {
    match format {
        ElapsedFormat::Minutes => MINUTE_MS,
        ElapsedFormat::Seconds => SECOND_MS,
    }
}

/// Elapsed time as `h:mm`, or `h:mm:ss`.
pub(crate) fn elapsed_text(elapsed_ms: u64, format: ElapsedFormat) -> String {
    let seconds = elapsed_ms / SECOND_MS;
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    match format {
        ElapsedFormat::Minutes => format!("{hours}:{minutes:02}"),
        ElapsedFormat::Seconds => format!("{hours}:{minutes:02}:{:02}", seconds % 60),
    }
}

/// Counted time of `snapshot` at `now_ms`: the published value, moved on
/// while the timer runs.
pub(crate) fn elapsed_at(snapshot: &WorkSessionSnapshot, now_ms: i64) -> u64 {
    if !snapshot.counting {
        return snapshot.elapsed_ms;
    }
    let since = u64::try_from(now_ms.saturating_sub(snapshot.as_of_ms)).unwrap_or(0);
    snapshot.elapsed_ms.saturating_add(since)
}

/// When the elapsed text of `snapshot` changes after `now_ms` (wall-clock
/// milliseconds); `None` while the timer stands.
pub(crate) fn next_change_ms(
    snapshot: &WorkSessionSnapshot,
    now_ms: i64,
    format: ElapsedFormat,
) -> Option<i64> {
    if !snapshot.counting {
        return None;
    }
    let period = period_ms(format);
    let elapsed = elapsed_at(snapshot, now_ms);
    let left = period - elapsed % period;
    Some(now_ms.saturating_add(i64::try_from(left).unwrap_or(i64::MAX)))
}

/// A notice, short enough for a key.
fn notice_text(problem: WorkSessionProblem) -> SystemText {
    match problem {
        WorkSessionProblem::StartFailed => SystemText::WorkStartFailed,
        WorkSessionProblem::StartInterrupted | WorkSessionProblem::VerificationInterrupted => {
            SystemText::WorkInterrupted
        }
        WorkSessionProblem::VerificationFailed => SystemText::WorkCheckFailed,
        WorkSessionProblem::NotReady => SystemText::WorkNotReady,
        WorkSessionProblem::ApprovalExpired => SystemText::WorkExpired,
        WorkSessionProblem::ApprovalInvalidated => SystemText::WorkCheckAgain,
        WorkSessionProblem::NeedsReview => SystemText::WorkReview,
    }
}

/// Whole seconds left in the confirmation window at `now` (rounded up, so
/// the countdown shows 5…1 for a 5 s window).
pub(crate) fn seconds_left(deadline: Instant, now: Instant) -> u64 {
    deadline
        .saturating_duration_since(now)
        .as_millis()
        .div_ceil(1000)
        .try_into()
        .unwrap_or(u64::MAX)
}

/// A title or detail of a work session face: a catalog text, or text of
/// its own (elapsed time, the countdown).
enum Text {
    System(SystemText),
    Own(String),
}

/// What a work session key shows in each key state.
struct Look {
    title: Text,
    detail: Option<Text>,
    indicator: Option<Indicator>,
    accent: Option<Accent>,
    glyph: Option<Glyph>,
}

/// The face of a work session key: `base` (the binding's face, with its
/// appearance) showing `snapshot` at `now_ms`, with `hint` as the detail
/// line. `seconds_left`: the countdown of an open confirmation window.
pub(crate) fn work_session_face(
    base: KeyFace,
    snapshot: &WorkSessionSnapshot,
    now_ms: i64,
    format: ElapsedFormat,
    hint: Option<&str>,
    seconds_left: Option<u64>,
) -> KeyFace {
    let look = look_of(snapshot, now_ms, format, seconds_left);
    let mut face = KeyFace {
        title: String::new(),
        detail: None,
        indicator: look.indicator,
        progress: None,
        toggle: None,
        accent: look.accent,
        glyph: look.glyph,
        ..base
    };
    face.text.title = None;
    face.text.detail = None;
    match look.title {
        Text::System(text) => {
            text.text(deckpilot_core::i18n::Language::En)
                .clone_into(&mut face.title);
            face.text.title = Some(TitleSource::System(text));
        }
        Text::Own(text) => face.title = text,
    }
    if let Some(hint) = hint {
        face.detail = Some(hint.to_owned());
    } else {
        match look.detail {
            Some(Text::System(text)) => face = face.with_system_detail(text),
            Some(Text::Own(text)) => face.detail = Some(text),
            None => {}
        }
    }
    face
}

/// What the key shows in the key state of `snapshot`.
fn look_of(
    snapshot: &WorkSessionSnapshot,
    now_ms: i64,
    format: ElapsedFormat,
    seconds_left: Option<u64>,
) -> Look {
    use WorkSessionKeyState as K;
    let elapsed = || Text::Own(elapsed_text(elapsed_at(snapshot, now_ms), format));
    let waiting = snapshot
        .waiting
        .then_some(Text::System(SystemText::WorkAnswerInApp));
    let attention = snapshot.attention().map(notice_text);
    match K::of(snapshot) {
        K::Idle => Look {
            title: Text::System(SystemText::WorkStart),
            detail: snapshot
                .notices
                .last()
                .map(|n| Text::System(notice_text(n.problem))),
            indicator: snapshot.notices.last().map(|_| Indicator::Warning),
            accent: None,
            glyph: Some(Glyph::Play),
        },
        K::Completed => Look {
            title: Text::Own(elapsed_text(
                snapshot.completed.as_ref().map_or(0, |c| c.elapsed_ms),
                format,
            )),
            detail: Some(Text::System(SystemText::WorkDone)),
            indicator: Some(Indicator::Ok),
            accent: Some(Accent::Grey),
            glyph: Some(Glyph::Check),
        },
        K::Starting => Look {
            title: if snapshot.counting {
                elapsed()
            } else {
                Text::System(SystemText::WorkStarting)
            },
            detail: waiting.or(Some(Text::System(SystemText::WorkStarting))),
            indicator: Some(Indicator::Running),
            accent: Some(Accent::Blue),
            glyph: Some(Glyph::Timer),
        },
        K::Working => Look {
            title: elapsed(),
            detail: Some(Text::System(SystemText::WorkWorking)),
            indicator: Some(if snapshot.notices.is_empty() {
                Indicator::Ok
            } else {
                Indicator::Warning
            }),
            accent: Some(Accent::Green),
            glyph: Some(Glyph::Timer),
        },
        K::Failed => Look {
            title: elapsed(),
            detail: attention.map(Text::System),
            indicator: Some(Indicator::Error),
            accent: Some(Accent::Red),
            glyph: Some(Glyph::Cross),
        },
        K::VerifyingEnd => Look {
            title: elapsed(),
            detail: waiting.or(Some(Text::System(SystemText::WorkChecking))),
            indicator: Some(Indicator::Running),
            accent: Some(Accent::Blue),
            glyph: Some(Glyph::Timer),
        },
        K::ReadyToFinish => Look {
            title: Text::System(SystemText::WorkConfirmEnd),
            detail: Some(seconds_left.map_or_else(elapsed, |left| Text::Own(left.to_string()))),
            indicator: Some(Indicator::Warning),
            accent: Some(Accent::Amber),
            glyph: Some(Glyph::Stop),
        },
        K::Expired => Look {
            title: elapsed(),
            detail: attention.map(Text::System),
            indicator: Some(Indicator::Warning),
            accent: Some(Accent::Amber),
            glyph: Some(Glyph::Bell),
        },
        K::Stopping => Look {
            title: Text::System(SystemText::WorkStopping),
            detail: None,
            indicator: Some(Indicator::Running),
            accent: Some(Accent::Blue),
            glyph: None,
        },
    }
}

impl Agent {
    /// The face of the work session key `control` of `device`, which is
    /// shown: `base` with the session's state and the key's hint.
    pub(super) fn work_session_key_face(
        &mut self,
        device: &DeviceId,
        control: ControlId,
        base: KeyFace,
    ) -> KeyFace {
        let snapshot = self.work_session_snapshot();
        let now = self.wall_ms();
        let format = self.work.elapsed_format();
        self.session_faces.due_ms = next_change_ms(&snapshot, now, format);
        let hint = self.stateful_hint(device, control).map(str::to_owned);
        let left = self
            .work
            .window()
            .filter(|w| snapshot.approval == Some(w.approval))
            .map(|w| seconds_left(w.deadline, self.work.mono_now()));
        work_session_face(base, &snapshot, now, format, hint.as_deref(), left)
    }

    /// When the run loop should wake up to redraw elapsed time: `None`
    /// unless a work session key is shown and its timer runs.
    pub(super) fn next_work_session_face_due(&self) -> Option<Instant> {
        let due = self.session_faces.due_ms()?;
        let left = u64::try_from(due.saturating_sub(self.wall_ms())).unwrap_or(0);
        Some(Instant::now() + Duration::from_millis(left))
    }

    /// The elapsed text changed: redraws the devices that show a work
    /// session key (only changed faces are sent).
    pub(super) fn on_work_session_face_due(&mut self) {
        let devices: Vec<DeviceId> = self.session_faces.shown.keys().cloned().collect();
        // Rescheduled by drawing; nothing again if no key is drawn.
        self.session_faces.due_ms = None;
        for device in devices {
            self.render(&device, false);
        }
    }

    /// When the elapsed text is redrawn next (wall-clock ms), for tests.
    #[cfg(feature = "test-hooks")]
    pub(super) fn work_session_face_due(&self) -> Option<i64> {
        self.session_faces.due_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckpilot_core::i18n::Language;
    use deckpilot_core::work_session::{CompletedSession, WorkSessionNotice, WorkSessionState};
    use deckpilot_core::{Color, FaceStyle, KeyAppearance, WorkSessionId};

    const T0: i64 = 1_800_000_000_000;

    fn snapshot(state: WorkSessionState, elapsed_ms: u64) -> WorkSessionSnapshot {
        let mut snapshot = WorkSessionSnapshot::idle(T0);
        snapshot.state = state;
        snapshot.elapsed_ms = elapsed_ms;
        snapshot.counting = state.timer_running();
        if state.has_session() {
            snapshot.session = Some(WorkSessionId::new());
        }
        snapshot
    }

    fn base() -> KeyFace {
        KeyFace::new(FaceStyle::Action, "Work Session")
    }

    fn face_of(snapshot: &WorkSessionSnapshot, left: Option<u64>) -> KeyFace {
        work_session_face(base(), snapshot, T0, ElapsedFormat::Minutes, None, left)
    }

    fn face(state: WorkSessionState, elapsed_ms: u64) -> KeyFace {
        face_of(&snapshot(state, elapsed_ms), None)
    }

    fn shown(face: &KeyFace) -> (&str, Option<&str>, Option<Indicator>) {
        (face.title.as_str(), face.detail.as_deref(), face.indicator)
    }

    fn notice(problem: WorkSessionProblem) -> WorkSessionNotice {
        WorkSessionNotice {
            problem,
            message: "a long message for the app".into(),
            at_ms: T0,
        }
    }

    #[test]
    fn every_key_state_has_its_face_colour_and_icon() {
        use Indicator::{Error, Ok, Running, Warning};
        use WorkSessionState as S;
        let hour = 3_900_000; // 1:05
        let idle = face(S::Idle, 0);
        assert_eq!(shown(&idle), ("Start Work", None, None));
        assert_eq!(idle.glyph, Some(Glyph::Play));
        let starting = face(S::Starting, 2_000);
        assert_eq!(shown(&starting), ("0:00", Some("Starting…"), Some(Running)));
        assert_eq!(starting.accent, Some(Accent::Blue));
        // Counted from the end of the start: no time yet.
        let mut not_counting = snapshot(S::Starting, 0);
        not_counting.counting = false;
        assert_eq!(
            shown(&face_of(&not_counting, None)),
            ("Starting…", Some("Starting…"), Some(Running))
        );
        let working = face(S::Working, hour);
        assert_eq!(shown(&working), ("1:05", Some("Working"), Some(Ok)));
        assert_eq!(
            (working.accent, working.glyph),
            (Some(Accent::Green), Some(Glyph::Timer))
        );
        assert_eq!(
            shown(&face(S::VerifyingEnd, hour)),
            ("1:05", Some("Checking…"), Some(Running))
        );
        // The confirmation window counts down.
        let ready = snapshot(S::ReadyToFinish, hour);
        for left in [5, 1] {
            let face = face_of(&ready, Some(left));
            assert_eq!(
                shown(&face),
                (
                    "Confirm end",
                    Some(left.to_string().as_str()),
                    Some(Warning)
                )
            );
            assert_eq!(
                (face.accent, face.glyph),
                (Some(Accent::Amber), Some(Glyph::Stop))
            );
        }
        assert_eq!(
            shown(&face(S::Stopping, hour)),
            ("Stopping…", None, Some(Running))
        );
        // Failed and expired keep the timer on the key.
        let mut failed = snapshot(S::Working, hour);
        failed.notices.push(notice(WorkSessionProblem::StartFailed));
        let face = face_of(&failed, None);
        assert_eq!(shown(&face), ("1:05", Some("Start failed"), Some(Error)));
        assert_eq!(
            (face.accent, face.glyph),
            (Some(Accent::Red), Some(Glyph::Cross))
        );
        let mut expired = snapshot(S::Working, hour);
        expired
            .notices
            .push(notice(WorkSessionProblem::ApprovalExpired));
        let face = face_of(&expired, None);
        assert_eq!(shown(&face), ("1:05", Some("Expired"), Some(Warning)));
        assert_eq!(
            (face.accent, face.glyph),
            (Some(Accent::Amber), Some(Glyph::Bell))
        );
        // Completed: the final duration.
        let mut done = snapshot(S::Idle, 0);
        done.completed = Some(CompletedSession {
            session: WorkSessionId::new(),
            elapsed_ms: hour,
            stopped_at_ms: T0,
        });
        let face = face_of(&done, None);
        assert_eq!(shown(&face), ("1:05", Some("Done"), Some(Ok)));
        assert_eq!(face.glyph, Some(Glyph::Check));
        // Waiting for an answer in the app.
        let mut waiting = snapshot(S::VerifyingEnd, hour);
        waiting.waiting = true;
        assert_eq!(
            face_of(&waiting, None).detail.as_deref(),
            Some("Answer in app")
        );
    }

    #[test]
    fn texts_follow_the_language() {
        let mut face = face(WorkSessionState::Working, 0);
        face.localize(Language::Pl, &|_, _| None);
        assert_eq!(face.detail.as_deref(), Some("W pracy"));
        let mut face = face_of(&snapshot(WorkSessionState::ReadyToFinish, 0), Some(3));
        face.localize(Language::Pl, &|_, _| None);
        assert_eq!(shown(&face).0, "Potwierdź koniec");
        assert_eq!(face.detail.as_deref(), Some("3"));
    }

    #[test]
    fn notices_warn() {
        let mut idle = snapshot(WorkSessionState::Idle, 0);
        idle.notices.push(notice(WorkSessionProblem::StartFailed));
        assert_eq!(
            shown(&face_of(&idle, None)),
            ("Start Work", Some("Start failed"), Some(Indicator::Warning))
        );
        let mut working = snapshot(WorkSessionState::Working, 0);
        working
            .notices
            .push(notice(WorkSessionProblem::NeedsReview));
        assert_eq!(
            shown(&face_of(&working, None)),
            ("0:00", Some("Working"), Some(Indicator::Warning))
        );
    }

    #[test]
    fn hints_replace_the_detail_and_appearance_is_kept() {
        let appearance = KeyAppearance {
            background: Some(Color([1, 2, 3]).into()),
            ..KeyAppearance::default()
        };
        let base = base().with_appearance(Some(&appearance));
        let ready = snapshot(WorkSessionState::ReadyToFinish, 0);
        let face = work_session_face(
            base,
            &ready,
            T0,
            ElapsedFormat::Minutes,
            Some("Too late"),
            Some(4),
        );
        assert_eq!(face.detail.as_deref(), Some("Too late"));
        assert_eq!(face.appearance, Some(appearance));
        assert_eq!(face.style, FaceStyle::Action);
    }

    #[test]
    fn the_countdown_rounds_up_to_whole_seconds() {
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        assert_eq!(seconds_left(at(5_000), now), 5);
        assert_eq!(seconds_left(at(4_001), now), 5);
        assert_eq!(seconds_left(at(4_000), now), 4);
        assert_eq!(seconds_left(at(1), now), 1);
        assert_eq!(seconds_left(now, at(10)), 0);
    }

    #[test]
    fn elapsed_is_h_mm_or_with_seconds() {
        assert_eq!(elapsed_text(0, ElapsedFormat::Minutes), "0:00");
        assert_eq!(elapsed_text(59_999, ElapsedFormat::Minutes), "0:00");
        assert_eq!(elapsed_text(60_000, ElapsedFormat::Minutes), "0:01");
        assert_eq!(elapsed_text(3_900_000, ElapsedFormat::Minutes), "1:05");
        assert_eq!(elapsed_text(36_000_000, ElapsedFormat::Minutes), "10:00");
        assert_eq!(elapsed_text(3_907_500, ElapsedFormat::Seconds), "1:05:07");
    }

    #[test]
    fn elapsed_moves_on_from_the_snapshot_while_the_timer_runs() {
        let working = snapshot(WorkSessionState::Working, 59_000);
        assert_eq!(elapsed_at(&working, T0 + 2000), 61_000);
        let stopping = snapshot(WorkSessionState::Stopping, 59_000);
        assert_eq!(elapsed_at(&stopping, T0 + 2000), 59_000);
        // A clock set back counts nothing.
        assert_eq!(elapsed_at(&working, T0 - 5000), 59_000);
    }

    #[test]
    fn the_next_change_is_the_next_boundary_of_elapsed_time() {
        let working = snapshot(WorkSessionState::Working, 59_000);
        assert_eq!(
            next_change_ms(&working, T0, ElapsedFormat::Minutes),
            Some(T0 + 1000)
        );
        assert_eq!(
            next_change_ms(&working, T0 + 1000, ElapsedFormat::Minutes),
            Some(T0 + 61_000)
        );
        assert_eq!(
            next_change_ms(&working, T0 + 250, ElapsedFormat::Seconds),
            Some(T0 + 1000)
        );
        for state in [WorkSessionState::Idle, WorkSessionState::Stopping] {
            assert_eq!(
                next_change_ms(&snapshot(state, 0), T0, ElapsedFormat::Seconds),
                None
            );
        }
        let mut starting = snapshot(WorkSessionState::Starting, 0);
        starting.counting = false;
        assert_eq!(next_change_ms(&starting, T0, ElapsedFormat::Seconds), None);
    }

    #[test]
    fn nothing_is_due_without_a_shown_key() {
        let device = DeviceId {
            model: deckpilot_device::DeviceModelId::new("test.model"),
            serial: "A".into(),
        };
        let mut faces = WorkSessionFaces {
            due_ms: Some(T0),
            ..WorkSessionFaces::default()
        };
        assert_eq!(faces.due_ms(), None);
        assert!(!faces.shows_keys());
        faces.set_shown(&device, BTreeSet::from([ControlId::Key { index: 0 }]));
        assert_eq!(faces.due_ms(), Some(T0));
        assert!(faces.shows_keys());
        faces.set_shown(&device, BTreeSet::new());
        assert_eq!(faces.due_ms(), None);
        faces.set_shown(&device, BTreeSet::from([ControlId::Key { index: 0 }]));
        faces.forget_device(&device);
        assert_eq!(faces.due_ms(), None);
    }
}
