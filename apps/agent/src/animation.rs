//! Animated keys on devices: scrolling titles (`marquee.rs`) and key
//! effects (`effects.rs`, `docs/key-effects.md`), on one thread per device.
//!
//! The service decides which keys animate: those of the page a device
//! shows whose title scrolls, or that have a key effect anchored to that
//! page. It hands them to the device's [`Animator`] with their base (the
//! cached still frame, or the scrolling title) and their effects, and
//! leaves their images to it. The animator renders each key at the
//! device's key size when what it shows changes (the title's offset, the
//! effect's quantized overlay), and sends only frames that differ from
//! the last one sent. It sleeps until the next change is due and blocks
//! without a timeout while nothing changes, so a finished effect or a
//! steady border costs nothing. It never touches the service task, so
//! input handling never waits for it.
//!
//! Frames are tagged with an epoch ([`crate::devices::DeviceIo::next_epoch`]):
//! a new list (a page, layout or profile switch, locking, an effect set or
//! cleared) starts a new epoch before the still images are sent, and frames
//! of an older epoch are dropped by the device thread. A device that
//! disconnects takes its animator with it; reconnecting makes the list
//! again.
//!
//! Rates: a scrolling title at most [`MARQUEE_FPS`] frames a second; a
//! pulse at most one frame every [`EFFECT_INTERVAL_MS`]; flashes and solid
//! borders only at their edges. While effects animate, their interval
//! stretches so that the device gets at most [`DEVICE_WRITE_BUDGET`] key
//! writes a second from pulses and scrolling titles together (scrolling
//! titles alone keep their rate).
//!
//! [`AnimationScheduler`] is the timing without the thread, driven by an
//! injectable clock in tests.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use deckpilot_core::key_effects::{EffectInstanceId, Overlay, ScheduledEffect, drawn, top};
use deckpilot_device::{ControlId, Frame};
use deckpilot_render::{Icons, Marquee};

use crate::marquee::{MARQUEE_FPS, MarqueeClock, ScrollingKey};

/// The shortest time between two frames of a pulsing key, in milliseconds
/// (10 frames a second). Measured by `the_cost_of_an_effect_is_bounded`
/// (`deckpilot-render`): about 0.1 ms per 72 px frame (compose + JPEG) and
/// 28 KB/s per key at this rate; see `docs/key-effects.md`.
pub const EFFECT_INTERVAL_MS: u32 = 100;

/// Most key writes a second of one device from pulses and scrolling titles
/// together; pulses slow down evenly to stay within it.
pub const DEVICE_WRITE_BUDGET: u32 = 60;

/// Writes a second pulses always get, however many titles scroll.
const MIN_EFFECT_WRITES: u32 = 10;

/// Composed frames kept per device (the overlays of still keys).
pub const OVERLAY_CACHE: usize = 64;

/// How far a key's effects may fall behind when the thread is late on the
/// edges of a flash (a loaded machine): each phase is then still drawn,
/// for its full length, instead of being skipped (five flashes always look
/// like five). Beyond it the effect catches up and may skip a phase.
pub const MAX_EFFECT_LAG: Duration = Duration::from_secs(2);

/// What an animated key shows under its effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Base {
    /// The key's still image, from the frame cache.
    Still(Frame),
    /// A scrolling title.
    Marquee(Box<ScrollingKey>),
}

/// A key the animator draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimatedKey {
    pub control: ControlId,
    pub base: Base,
    /// Its effects, greatest rank first; the top unfinished one is drawn.
    pub effects: Vec<ScheduledEffect>,
}

impl From<ScrollingKey> for AnimatedKey {
    fn from(key: ScrollingKey) -> Self {
        Self {
            control: key.control,
            base: Base::Marquee(Box::new(key)),
            effects: Vec::new(),
        }
    }
}

/// What a key shows: frames are rendered only when it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shown {
    offset: Option<u32>,
    overlay: Option<Overlay>,
}

#[derive(Debug)]
struct Slot {
    key: AnimatedKey,
    marquee: Option<Marquee>,
    /// When the title started scrolling, on the scheduler's clock.
    started: Duration,
    /// When the next frame is due; `None`: nothing changes any more.
    due: Option<Duration>,
    /// When the effects' next change is due.
    effect_due: Option<Duration>,
    /// How far the effects' clock runs behind the scheduler's: the time a
    /// late thread lost on flash edges ([`MAX_EFFECT_LAG`]).
    lag: Duration,
    shown: Option<Shown>,
}

/// What the scheduler did, for tests and the cost measurement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnimationStats {
    /// Frames rendered and sent.
    pub frames: usize,
    /// Frames due that had not changed: not rendered, not sent.
    pub unchanged: usize,
    /// Effect frames composed, and those taken from the cache.
    pub composed: usize,
    pub cached: usize,
}

/// The frames of animated keys, as a pure function of the time.
#[derive(Debug)]
pub struct AnimationScheduler {
    slots: BTreeMap<ControlId, Slot>,
    icons: Icons,
    fps: u32,
    base_interval_ms: u32,
    budget: u32,
    /// The pulse interval for the current list (stretched by the budget).
    effect_interval_ms: u32,
    cache: VecDeque<((ControlId, Overlay), Frame)>,
    /// The effects with an end this scheduler was handed, and when they
    /// end: one handed again (its page shown again) is not late. Kept
    /// until [`MAX_EFFECT_LAG`] after their end.
    seen: BTreeMap<EffectInstanceId, Duration>,
    stats: AnimationStats,
}

impl Default for AnimationScheduler {
    fn default() -> Self {
        Self::new(MARQUEE_FPS, EFFECT_INTERVAL_MS, DEVICE_WRITE_BUDGET)
    }
}

impl AnimationScheduler {
    pub fn new(fps: u32, effect_interval_ms: u32, budget: u32) -> Self {
        Self {
            slots: BTreeMap::new(),
            icons: Icons::default(),
            fps: fps.max(1),
            base_interval_ms: effect_interval_ms.max(1),
            budget: budget.max(1),
            effect_interval_ms: effect_interval_ms.max(1),
            cache: VecDeque::new(),
            seen: BTreeMap::new(),
            stats: AnimationStats::default(),
        }
    }

    /// Animates exactly `keys` from `now`; a key whose title does not
    /// scroll and that has no effect is left out. A title that scrolled
    /// with the same face and size keeps its place in the cycle; effects
    /// keep their own start. An effect with an end handed for the first
    /// time after it started (the list came late: a loaded machine) puts
    /// its key's effects behind by that delay, at most [`MAX_EFFECT_LAG`],
    /// so none of its phases is skipped. The same holds for one first
    /// handed after a page switch (before its end plus the cap) or after
    /// the device reconnected: it plays from its first phase, up to 2 s
    /// late, and may end on the device up to 2 s after watchers are told.
    /// Every key's current frame is sent again (frames of the list before
    /// may have been dropped).
    pub fn set(&mut self, keys: Vec<AnimatedKey>, icons: Icons, now: Duration) {
        let mut previous = std::mem::take(&mut self.slots);
        self.seen
            .retain(|_, ends| ends.saturating_add(MAX_EFFECT_LAG) > now);
        for key in keys {
            let marquee = match &key.base {
                Base::Marquee(title) => {
                    deckpilot_render::marquee(&title.face, title.width, title.height, &icons)
                }
                Base::Still(_) => None,
            };
            if marquee.is_none() && key.effects.is_empty() {
                continue;
            }
            let old = previous.remove(&key.control);
            let started = old
                .as_ref()
                .filter(|old| old.key.base == key.base && old.marquee == marquee)
                .map_or(now, |old| old.started);
            // The same effects keep the time they lost; other effects
            // start from the delay of the newest one handed late (#727).
            let lag = old
                .as_ref()
                .filter(|old| old.key.effects == key.effects)
                .map_or_else(|| self.late_by(&key.effects, now), |old| old.lag);
            for effect in &key.effects {
                if let Some(ends) = effect.ends {
                    self.seen.insert(effect.instance, ends);
                }
            }
            if old.is_none_or(|old| old.key.base != key.base) {
                self.cache
                    .retain(|((control, _), _)| *control != key.control);
            }
            self.slots.insert(
                key.control,
                Slot {
                    key,
                    marquee,
                    started,
                    due: Some(now),
                    effect_due: Some(now),
                    lag,
                    shown: None,
                },
            );
        }
        for control in previous.keys() {
            self.cache.retain(|((cached, _), _)| cached != control);
        }
        self.icons = icons;
        self.effect_interval_ms = self.budgeted_interval();
    }

    /// How late `effects` were handed: the time since the newest one with
    /// an end not handed before started, at most [`MAX_EFFECT_LAG`].
    fn late_by(&self, effects: &[ScheduledEffect], now: Duration) -> Duration {
        effects
            .iter()
            .filter(|effect| effect.ends.is_some() && !self.seen.contains_key(&effect.instance))
            .map(|effect| now.saturating_sub(effect.started))
            .min()
            .map_or(Duration::ZERO, |late| late.min(MAX_EFFECT_LAG))
    }

    /// The pulse interval within the device's write budget.
    fn budgeted_interval(&self) -> u32 {
        let pulsing = self
            .slots
            .values()
            .filter(|slot| slot.key.effects.iter().any(|e| e.spec.is_continuous()))
            .count();
        let scrolling = self.slots.values().filter(|s| s.marquee.is_some()).count();
        let pulsing = u32::try_from(pulsing).unwrap_or(u32::MAX);
        let scrolling = u32::try_from(scrolling).unwrap_or(u32::MAX);
        let available = self
            .budget
            .saturating_sub(scrolling.saturating_mul(self.fps))
            .max(MIN_EFFECT_WRITES);
        let needed = (1000_u32.saturating_mul(pulsing)).div_ceil(available);
        self.base_interval_ms.max(needed)
    }

    /// The pulse interval now in use.
    pub fn effect_interval_ms(&self) -> u32 {
        self.effect_interval_ms
    }

    /// Stops every animation.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.cache.clear();
        self.seen.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The controls animated, in order.
    pub fn controls(&self) -> Vec<ControlId> {
        self.slots.keys().copied().collect()
    }

    /// When the next frame is due; `None` when nothing changes any more
    /// (the thread then sleeps until a new list arrives).
    pub fn next_due(&self) -> Option<Duration> {
        self.slots.values().filter_map(|slot| slot.due).min()
    }

    /// The frames due at `now` that differ from the ones sent.
    ///
    /// A title is drawn at its offset `now`, catching up if the thread was
    /// late. An effect is too, except on a flash edge drawn late: its
    /// key's effects then fall behind by the delay (at most
    /// [`MAX_EFFECT_LAG`]), so the phase that edge starts is drawn and
    /// lasts its full length rather than being skipped.
    pub fn due(&mut self, now: Duration) -> Vec<(ControlId, Frame)> {
        let mut frames = Vec::new();
        let interval = self.effect_interval_ms;
        for slot in self.slots.values_mut() {
            if slot.due.is_none_or(|due| due > now) {
                continue;
            }
            if let Some(edge) = slot.effect_due.filter(|due| *due <= now) {
                let at = edge.saturating_sub(slot.lag);
                if top(&slot.key.effects, at).is_some_and(|e| !e.spec.is_continuous()) {
                    slot.lag = (slot.lag + now.saturating_sub(edge)).min(MAX_EFFECT_LAG);
                }
            }
            let effects_at = now.saturating_sub(slot.lag);
            let elapsed = now.saturating_sub(slot.started);
            let offset = slot.marquee.map(|marquee| marquee.offset_at(elapsed));
            let overlay = drawn(&slot.key.effects, effects_at).map(|(_, overlay)| overlay);
            let shown = Shown { offset, overlay };
            if slot.shown == Some(shown) {
                self.stats.unchanged += 1;
            } else {
                let frame = render(
                    slot,
                    offset,
                    overlay,
                    &self.icons,
                    &mut self.cache,
                    &mut self.stats,
                );
                frames.push((slot.key.control, frame));
                slot.shown = Some(shown);
                self.stats.frames += 1;
            }
            let title_due = slot.marquee.map(|marquee| {
                slot.started + deckpilot_render::next_frame(&marquee, elapsed, self.fps)
            });
            slot.effect_due = top(&slot.key.effects, effects_at)
                .and_then(|e| e.next_change(effects_at, interval))
                .map(|change| change + slot.lag);
            slot.due = match (title_due, slot.effect_due) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        frames
    }

    pub fn stats(&self) -> AnimationStats {
        self.stats
    }
}

/// The frame of `slot` at `offset` with `overlay` drawn over it. Overlays
/// of still keys are cached ([`OVERLAY_CACHE`], least recently used out).
fn render(
    slot: &Slot,
    offset: Option<u32>,
    overlay: Option<Overlay>,
    icons: &Icons,
    cache: &mut VecDeque<((ControlId, Overlay), Frame)>,
    stats: &mut AnimationStats,
) -> Frame {
    let key = &slot.key;
    match &key.base {
        Base::Still(base) => {
            let Some(overlay) = overlay else {
                return base.clone();
            };
            let wanted = (key.control, overlay);
            if let Some(at) = cache.iter().position(|(cached, _)| *cached == wanted) {
                let entry = cache.remove(at).expect("found");
                let frame = entry.1.clone();
                cache.push_back(entry);
                stats.cached += 1;
                return frame;
            }
            let frame = deckpilot_render::compose(base, &overlay);
            stats.composed += 1;
            if cache.len() >= OVERLAY_CACHE {
                cache.pop_front();
            }
            cache.push_back((wanted, frame.clone()));
            frame
        }
        Base::Marquee(title) => {
            #[expect(
                clippy::cast_precision_loss,
                reason = "offsets are a few hundred pixels"
            )]
            let frame = deckpilot_render::render_scrolled(
                &title.face,
                title.width,
                title.height,
                icons,
                &title.look,
                offset.unwrap_or(0) as f32,
            );
            match overlay {
                Some(overlay) => {
                    stats.composed += 1;
                    deckpilot_render::compose(&frame, &overlay)
                }
                None => frame,
            }
        }
    }
}

/// Where an animator sends its frames: the device's I/O thread, with the
/// epoch they were made in.
pub type FrameSink = Box<dyn Fn(u64, Vec<(ControlId, Frame)>) + Send>;

enum Message {
    Set {
        keys: Vec<AnimatedKey>,
        icons: Icons,
        epoch: u64,
    },
}

/// The animated keys of one device, on a thread of its own: it sleeps
/// until the next frame is due (or a new list arrives), and not at all
/// while nothing changes.
pub struct Animator {
    messages: Option<mpsc::Sender<Message>>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Animator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Animator").finish_non_exhaustive()
    }
}

impl Animator {
    pub fn spawn(name: &str, sink: FrameSink, clock: MarqueeClock) -> std::io::Result<Self> {
        let (messages, inbox) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name(format!("animation-{name}"))
            .spawn(move || run(&inbox, &sink, &clock))?;
        Ok(Self {
            messages: Some(messages),
            thread: Some(thread),
        })
    }

    /// Animates `keys` from now on, their frames tagged with `epoch`.
    pub fn set(&self, keys: Vec<AnimatedKey>, icons: Icons, epoch: u64) {
        if let Some(messages) = &self.messages {
            let _ = messages.send(Message::Set { keys, icons, epoch });
        }
    }
}

impl Drop for Animator {
    /// Stops the thread: it ends after the frame it may be rendering.
    fn drop(&mut self) {
        self.messages = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(inbox: &mpsc::Receiver<Message>, sink: &FrameSink, clock: &MarqueeClock) {
    let mut scheduler = AnimationScheduler::default();
    let mut epoch = 0;
    loop {
        let due = scheduler.next_due();
        let message = match due {
            None => inbox
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            Some(due) => inbox.recv_timeout(due.saturating_sub(clock())),
        };
        match message {
            Ok(Message::Set {
                keys,
                icons,
                epoch: next,
            }) => {
                epoch = next;
                scheduler.set(keys, icons, clock());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        let now = clock();
        let frames = scheduler.due(now);
        if !frames.is_empty() {
            // Frames on their timer: how late the thread woke for them.
            if crate::perf::enabled()
                && let Some(due) = due.filter(|due| *due <= now)
            {
                crate::perf::time(crate::perf::Timing::FrameLag, now.saturating_sub(due));
                crate::perf::count(crate::perf::Count::Frames, frames.len());
            }
            sink(epoch, frames);
        }
    }
}

#[cfg(test)]
#[path = "animation_tests.rs"]
mod tests;
