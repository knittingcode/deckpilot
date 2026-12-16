//! Optional performance counters for hardware QA (`docs/hardware-qa.md`,
//! "Agent-side counters").
//!
//! Off unless the agent starts with `DECKPILOT_PERF_STATS` set (`1`: one
//! summary a second; a number from 100 to 60000: every that many
//! milliseconds). Off, every hook is one relaxed atomic load and reads no
//! clock. On, the hooks add to counters of the current window, and a
//! thread of its own logs one `INFO` line per window in which anything
//! happened (target `deckpilot_agent::perf`), never one per event:
//!
//! ```text
//! perf run=1a2b3c4d5e6f seq=3 uptime_ms=4002 unix_ms=… window_ms=1000 inputs=2
//!      input_queue=n:2,p50:41us,p95:52us,max:52us dispatch=… gesture=… action=…
//!      detached=… frames=9 frame_lag=… images=11 image_queue=… flushes=10
//!      flush=… brightness=0
//! ```
//!
//! What each one measures, all inside the agent (nothing here knows when
//! a key was physically pressed or when the device showed an image):
//!
//! - `inputs`: inputs the device threads read; `input_queue`: from the
//!   read (when the HID read returned) to the service task taking it.
//! - `dispatch`: from the instant an input or gesture could be acted on (an
//!   edge's read, a gesture's recognition: an input or a passed deadline)
//!   to its dispatch; `gesture`: from the sequence's first press to the
//!   dispatch of its gesture (includes the double-click window and the
//!   hold of a long press).
//! - `action`: the binding's run on the service task (an action in place
//!   from dispatch to done; for a plugin action, workflow or terminal
//!   session, until it was handed off); `detached`: a plugin action's run
//!   on its own thread.
//! - `frames`: animated key frames (key effects and scrolling titles)
//!   sent on a timer; `frame_lag`: how late the animator woke for them
//!   compared to when they were due.
//! - `images`: key images handed to the driver; `image_queue`: encoding
//!   and queueing them (`set_image`, `clear_image`); `flushes` and
//!   `flush`: the driver's writes of queued images to the device (`flush`,
//!   the USB writes on a Stream Deck); `brightness`: brightness writes.
//!
//! The agent's CPU and memory are not part of it: `hardware-effects`
//! samples them from outside (`ps`, `metrics.tsv`).
//!
//! Timings are `n` (count), the 50th and 95th percentile and the maximum,
//! in microseconds, of at most [`KEPT`] samples a window (more are counted
//! and their maximum kept). `run` is `DECKPILOT_PERF_RUN` (letters, digits,
//! `-` and `_`, at most 36) so a tool can tell its run's lines from others;
//! `seq`, `uptime_ms` (monotonic, since the counters started) and
//! `unix_ms` (the window's end) order and place the windows. No line holds
//! a serial, a name or a path.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tracing::info;

/// Turns the counters on: `1`, or the window in milliseconds.
pub const ENV: &str = "DECKPILOT_PERF_STATS";
/// The run id written into each line.
pub const RUN_ENV: &str = "DECKPILOT_PERF_RUN";

/// Samples kept per timing and window; beyond it only `n` and `max` grow.
pub const KEPT: usize = 4096;

const DEFAULT_WINDOW: Duration = Duration::from_secs(1);

static ENABLED: AtomicBool = AtomicBool::new(false);
static WINDOW: Mutex<Window> = Mutex::new(Window::new());

/// Whether the counters are on. The only cost of a hook while they are
/// off.
#[inline]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// `Instant::now()` when the counters are on: the start of a timing.
#[inline]
pub fn start() -> Option<Instant> {
    enabled().then(Instant::now)
}

/// A duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timing {
    InputQueue,
    Dispatch,
    Gesture,
    Action,
    Detached,
    FrameLag,
    ImageQueue,
    Flush,
}

impl Timing {
    const ALL: [Self; 8] = [
        Self::InputQueue,
        Self::Dispatch,
        Self::Gesture,
        Self::Action,
        Self::Detached,
        Self::FrameLag,
        Self::ImageQueue,
        Self::Flush,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::InputQueue => "input_queue",
            Self::Dispatch => "dispatch",
            Self::Gesture => "gesture",
            Self::Action => "action",
            Self::Detached => "detached",
            Self::FrameLag => "frame_lag",
            Self::ImageQueue => "image_queue",
            Self::Flush => "flush",
        }
    }
}

/// A number of things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    Inputs,
    Frames,
    Images,
    Flushes,
    Brightness,
}

impl Count {
    const ALL: [Self; 5] = [
        Self::Inputs,
        Self::Frames,
        Self::Images,
        Self::Flushes,
        Self::Brightness,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Inputs => "inputs",
            Self::Frames => "frames",
            Self::Images => "images",
            Self::Flushes => "flushes",
            Self::Brightness => "brightness",
        }
    }
}

/// Adds `duration` to `timing`, when the counters are on.
#[inline]
pub fn time(timing: Timing, duration: Duration) {
    if enabled() {
        lock().timings[timing as usize].add(duration);
    }
}

/// Adds the time since `from` ([`start`]) to `timing`.
#[inline]
pub fn since(timing: Timing, from: Option<Instant>) {
    if let Some(from) = from {
        time(timing, from.elapsed());
    }
}

/// Adds the time from `from` to now to `timing`; an instant from a clock a
/// test moves may lie ahead, which counts as zero.
#[inline]
pub fn since_instant(timing: Timing, from: Instant) {
    if enabled() {
        time(timing, Instant::now().saturating_duration_since(from));
    }
}

/// Adds `n` to `count`, when the counters are on.
#[inline]
pub fn count(count: Count, n: usize) {
    if enabled() && n > 0 {
        lock().counts[count as usize] += n as u64;
    }
}

fn lock() -> MutexGuard<'static, Window> {
    WINDOW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Samples {
    n: u64,
    max_us: u64,
    kept: Vec<u64>,
}

impl Samples {
    const fn new() -> Self {
        Self {
            n: 0,
            max_us: 0,
            kept: Vec::new(),
        }
    }

    fn add(&mut self, duration: Duration) {
        let us = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        self.n += 1;
        self.max_us = self.max_us.max(us);
        if self.kept.len() < KEPT {
            self.kept.push(us);
        }
    }
}

/// `n:…,p50:…us,p95:…us,max:…us`, or `-` with no sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub n: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
}

impl Summary {
    fn of(samples: &Samples) -> Option<Self> {
        if samples.n == 0 {
            return None;
        }
        let mut sorted = samples.kept.clone();
        sorted.sort_unstable();
        // Nearest rank: the smallest sample with at least q % of the
        // samples at or below it (of two, the 95th percentile is the
        // larger).
        let at = |q: usize| sorted[(sorted.len() * q).div_ceil(100).max(1) - 1];
        Some(Self {
            n: samples.n,
            p50_us: at(50),
            p95_us: at(95),
            max_us: samples.max_us,
        })
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "n:{},p50:{}us,p95:{}us,max:{}us",
            self.n, self.p50_us, self.p95_us, self.max_us
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Window {
    timings: [Samples; Timing::ALL.len()],
    counts: [u64; Count::ALL.len()],
}

impl Window {
    const fn new() -> Self {
        Self {
            timings: [const { Samples::new() }; Timing::ALL.len()],
            counts: [0; Count::ALL.len()],
        }
    }

    fn is_empty(&self) -> bool {
        self.counts.iter().all(|c| *c == 0) && self.timings.iter().all(|t| t.n == 0)
    }
}

/// The summary of one window, as logged.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub run: String,
    pub seq: u64,
    pub uptime_ms: u64,
    pub unix_ms: u64,
    pub window_ms: u64,
    counts: [u64; Count::ALL.len()],
    timings: [Option<Summary>; Timing::ALL.len()],
}

impl Line {
    pub fn count(&self, count: Count) -> u64 {
        self.counts[count as usize]
    }

    pub fn timing(&self, timing: Timing) -> Option<&Summary> {
        self.timings[timing as usize].as_ref()
    }
}

impl fmt::Display for Line {
    /// The fields after `perf`, as `key=value` separated by spaces.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "run={} seq={} uptime_ms={} unix_ms={} window_ms={}",
            self.run, self.seq, self.uptime_ms, self.unix_ms, self.window_ms
        )?;
        for field in FIELDS {
            match field {
                Field::Count(count) => write!(f, " {}={}", count.name(), self.count(count))?,
                Field::Timing(timing) => match self.timing(timing) {
                    Some(summary) => write!(f, " {}={summary}", timing.name())?,
                    None => write!(f, " {}=-", timing.name())?,
                },
            }
        }
        Ok(())
    }
}

/// One field of a line.
#[derive(Debug, Clone, Copy)]
enum Field {
    Count(Count),
    Timing(Timing),
}

/// The fields in the order they are written: by the path an input takes,
/// then frames and writes.
const FIELDS: [Field; 13] = [
    Field::Count(Count::Inputs),
    Field::Timing(Timing::InputQueue),
    Field::Timing(Timing::Dispatch),
    Field::Timing(Timing::Gesture),
    Field::Timing(Timing::Action),
    Field::Timing(Timing::Detached),
    Field::Count(Count::Frames),
    Field::Timing(Timing::FrameLag),
    Field::Count(Count::Images),
    Field::Timing(Timing::ImageQueue),
    Field::Count(Count::Flushes),
    Field::Timing(Timing::Flush),
    Field::Count(Count::Brightness),
];

/// The window `ENV` asks for: `None` when the counters stay off.
pub fn window_of(value: Option<&str>) -> Option<Duration> {
    match value.map(str::trim)? {
        "" | "0" => None,
        "1" => Some(DEFAULT_WINDOW),
        text => text
            .parse::<u64>()
            .ok()
            .filter(|ms| (100..=60_000).contains(ms))
            .map(Duration::from_millis),
    }
}

/// `RUN_ENV` as written: only letters, digits, `-` and `_`, at most 36.
pub fn run_of(value: Option<&str>) -> String {
    value
        .map(|v| {
            v.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(36)
                .collect::<String>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "-".into())
}

/// Turns the counters on when [`ENV`] asks for them and starts the thread
/// that logs their windows. Called once, when the agent starts.
pub fn start_from_env() {
    let Some(window) = window_of(std::env::var(ENV).ok().as_deref()) else {
        return;
    };
    let run = run_of(std::env::var(RUN_ENV).ok().as_deref());
    *lock() = Window::new();
    ENABLED.store(true, Ordering::Relaxed);
    info!(target: "deckpilot_agent::perf", run = %run, window_ms = window.as_millis(), "performance counters on");
    let spawned = std::thread::Builder::new()
        .name("perf-stats".into())
        .spawn(move || report(&run, window));
    if spawned.is_err() {
        ENABLED.store(false, Ordering::Relaxed);
    }
}

/// Logs the line of each window in which anything happened, until the
/// process ends.
fn report(run: &str, window: Duration) {
    let started = Instant::now();
    let mut seq = 0;
    let mut next = started + window;
    loop {
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next += window;
        let Some(line) = take(run, seq + 1, started, window) else {
            continue;
        };
        seq += 1;
        info!(target: "deckpilot_agent::perf", "perf {line}");
    }
}

/// Takes the counters of the window that ends now.
fn take(run: &str, seq: u64, started: Instant, window: Duration) -> Option<Line> {
    let taken = std::mem::replace(&mut *lock(), Window::new());
    summarise(
        &taken,
        run,
        seq,
        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        window,
    )
}

/// The line of `window`; `None` when nothing happened in it.
fn summarise(
    window: &Window,
    run: &str,
    seq: u64,
    uptime_ms: u64,
    length: Duration,
) -> Option<Line> {
    if window.is_empty() {
        return None;
    }
    Some(Line {
        run: run.to_owned(),
        seq,
        uptime_ms,
        unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        window_ms: u64::try_from(length.as_millis()).unwrap_or(u64::MAX),
        counts: window.counts,
        timings: Timing::ALL.map(|t| Summary::of(&window.timings[t as usize])),
    })
}

/// The counters for other modules' tests: on while the guard lives (one
/// such test at a time), with what was counted meanwhile. Other tests
/// running at the same time may add to them: check with `>=`.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    static SERIAL: Mutex<()> = Mutex::new(());

    pub(crate) struct On(#[allow(dead_code)] MutexGuard<'static, ()>);

    pub(crate) fn on() -> On {
        let guard = SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *lock() = Window::new();
        ENABLED.store(true, Ordering::Relaxed);
        On(guard)
    }

    /// The counters off while the guard lives: no test turns them on.
    pub(crate) fn off() -> MutexGuard<'static, ()> {
        let guard = SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ENABLED.store(false, Ordering::Relaxed);
        *lock() = Window::new();
        guard
    }

    impl On {
        /// What was counted since [`on`] (or the last call).
        #[expect(
            clippy::unused_self,
            reason = "only the test holding the counters on reads them"
        )]
        pub(crate) fn taken(&self) -> Line {
            let taken = std::mem::replace(&mut *lock(), Window::new());
            summarise(&taken, "test", 1, 0, DEFAULT_WINDOW).unwrap_or(Line {
                run: "test".into(),
                seq: 1,
                uptime_ms: 0,
                unix_ms: 0,
                window_ms: 1000,
                counts: [0; Count::ALL.len()],
                timings: [const { None }; Timing::ALL.len()],
            })
        }
    }

    impl Drop for On {
        fn drop(&mut self) {
            ENABLED.store(false, Ordering::Relaxed);
            *lock() = Window::new();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_no_clock_is_read_and_nothing_counted() {
        let _off = testing::off();
        assert!(!enabled());
        assert_eq!(start(), None, "no clock is read");
        count(Count::Images, 3);
        time(Timing::Flush, Duration::from_millis(2));
        since_instant(Timing::Dispatch, Instant::now());
        since(Timing::Action, None);
        assert!(lock().is_empty());
    }

    #[test]
    fn on_the_hooks_count() {
        let on = testing::on();
        count(Count::Brightness, 2);
        since_instant(Timing::Detached, Instant::now());
        // A clock a test moves may put the instant ahead: zero, no panic.
        since_instant(Timing::Detached, Instant::now() + Duration::from_secs(5));
        let line = on.taken();
        assert!(line.count(Count::Brightness) >= 2);
        assert!(line.timing(Timing::Detached).is_some_and(|t| t.n >= 2));
    }

    #[test]
    fn a_window_is_summarised() {
        let mut window = Window::new();
        assert_eq!(summarise(&window, "r", 1, 0, DEFAULT_WINDOW), None, "empty");
        for ms in 1..=100 {
            window.timings[Timing::Flush as usize].add(Duration::from_millis(ms));
        }
        window.counts[Count::Images as usize] = 15;
        window.counts[Count::Flushes as usize] = 10;
        let line = summarise(&window, "1a2b", 7, 4002, DEFAULT_WINDOW).expect("a line");
        assert_eq!(line.count(Count::Images), 15);
        assert_eq!(
            line.timing(Timing::Flush),
            Some(&Summary {
                n: 100,
                p50_us: 50_000,
                p95_us: 95_000,
                max_us: 100_000,
            })
        );
        assert_eq!(line.timing(Timing::Dispatch), None);
        let text = line.to_string();
        assert!(
            text.starts_with("run=1a2b seq=7 uptime_ms=4002 unix_ms="),
            "{text}"
        );
        assert!(
            text.contains(" window_ms=1000 inputs=0 input_queue=- "),
            "{text}"
        );
        assert!(
            text.contains(" images=15 image_queue=- flushes=10 flush=n:100,p50:50000us,p95:95000us,max:100000us brightness=0"),
            "{text}"
        );
        assert!(
            !text.contains(' ') || text.split(' ').all(|f| f.contains('=')),
            "{text}"
        );
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        let summary = |values: &[u64]| {
            let mut samples = Samples::new();
            for v in values {
                samples.add(Duration::from_micros(*v));
            }
            Summary::of(&samples).unwrap()
        };
        let two = summary(&[10, 900]);
        assert_eq!((two.p50_us, two.p95_us, two.max_us), (10, 900, 900));
        let one = summary(&[42]);
        assert_eq!((one.p50_us, one.p95_us), (42, 42));
        let twenty: Vec<u64> = (1..=20).collect();
        let twenty = summary(&twenty);
        assert_eq!((twenty.p50_us, twenty.p95_us), (10, 19));
    }

    #[test]
    fn samples_beyond_the_limit_are_counted() {
        let mut samples = Samples::new();
        for _ in 0..KEPT + 10 {
            samples.add(Duration::from_micros(5));
        }
        samples.add(Duration::from_millis(40));
        assert_eq!(samples.kept.len(), KEPT, "memory is bounded");
        let summary = Summary::of(&samples).unwrap();
        assert_eq!(summary.n, KEPT as u64 + 11);
        assert_eq!(summary.max_us, 40_000, "the maximum of every sample");
    }

    #[test]
    fn the_environment_turns_it_on() {
        assert_eq!(window_of(None), None);
        assert_eq!(window_of(Some("")), None);
        assert_eq!(window_of(Some("0")), None);
        assert_eq!(window_of(Some("1")), Some(DEFAULT_WINDOW));
        assert_eq!(window_of(Some("250")), Some(Duration::from_millis(250)));
        assert_eq!(window_of(Some("50")), None, "too short");
        assert_eq!(window_of(Some("yes")), None);
        assert_eq!(run_of(Some("1a2b-3c_4")), "1a2b-3c_4");
        assert_eq!(run_of(Some("a b/../c\n")), "abc", "nothing but the id");
        assert_eq!(run_of(Some(&"x".repeat(80))).len(), 36);
        assert_eq!(run_of(None), "-");
    }
}
