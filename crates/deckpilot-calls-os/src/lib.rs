//! The live operating-system sources of Calls (`docs/calls.md`,
//! "Operating-system event sources"): whether **some app records from a
//! microphone**, for [`deckpilot_calls::os_signals::Watch::Microphone`].
//!
//! | Platform | Source | Permission |
//! | --- | --- | --- |
//! | macOS | Core Audio: the process objects' `IsRunningInput` (14.2 and later), else the input devices' `DeviceIsRunningSomewhere` ([`macos`]) | none requested: no audio is read, no prompt; `coreaudiod` runs TCC preflight checks (macOS 27.2), and readings from the agent's own process are unverified |
//! | Linux | `PipeWire`: running `Stream/Input/Audio` nodes of `pw-dump` ([`pipewire`]) | none |
//! | Windows | none yet: [`microphone_source`] is `None` | |
//!
//! - **Nothing but a yes or no leaves.** A sample is
//!   [`Signals::microphone_in_use`]; no process id, name, bundle id or
//!   device name is kept or logged.
//! - **Never guessed.** A source that cannot tell (a device that both plays
//!   and records is running, `pw-dump` missing or failing, a sample too
//!   old) answers an error or [`Tri::Unknown`], which the provider never
//!   takes for "not in use".
//! - **Off the agent's thread.** The platform is read on a thread of the
//!   source's own, every [`MACOS_EVERY`] or [`LINUX_EVERY`]; the provider's
//!   poll reads the latest sample ([`LiveSource`]). The thread ends when
//!   the source is dropped.
//! - **Debounced by the engine**: a meeting is believed after the
//!   microphone was in use for 2 s, and ends 8 s after it is free
//!   (`deckpilot_calls::engine`).

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use deckpilot_calls::FailureCode;
use deckpilot_calls::clock::Instant;
use deckpilot_calls::os_signals::{Platform, SignalSource, Signals, SourceError};
use deckpilot_calls::provider::Tri;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(unix)]
pub mod pipewire;

#[cfg(test)]
mod tests;

/// How often macOS is read (a few property reads).
pub const MACOS_EVERY: Duration = Duration::from_secs(1);
/// How often `pw-dump` runs (a process and the whole graph as JSON).
pub const LINUX_EVERY: Duration = Duration::from_secs(2);

/// A sample older than this many periods is no sample (the platform read
/// hangs): the source answers `source-stale`.
const STALE_PERIODS: u32 = 4;

/// The live microphone source of this platform, reading at once (the
/// first sample is there when this returns), or `None` where there is
/// none (Windows, other systems) or its thread could not start.
pub fn microphone_source() -> Option<LiveSource> {
    #[cfg(target_os = "macos")]
    {
        LiveSource::spawn(Platform::MacOs, MACOS_EVERY, macos::sample_microphone).ok()
    }
    #[cfg(target_os = "linux")]
    {
        LiveSource::spawn(Platform::Linux, LINUX_EVERY, || {
            pipewire::sample(std::path::Path::new(pipewire::PW_DUMP), pipewire::TIMEOUT)
        })
        .ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// The monotonic clock a [`LiveSource`] stamps its samples with and
/// judges their age by: the system's, or one a test holds still.
type Clock = Arc<dyn Fn() -> std::time::Instant + Send + Sync>;

/// The latest sample and when it was taken.
struct Latest {
    at: std::time::Instant,
    result: Result<Signals, SourceError>,
}

/// A [`SignalSource`] whose platform reads run on a thread of its own:
/// `sample` answers the latest one, or `source-stale` when it is older
/// than [`STALE_PERIODS`] periods.
pub struct LiveSource {
    platform: Platform,
    latest: Arc<Mutex<Latest>>,
    max_age: Duration,
    clock: Clock,
    /// Dropping it ends the thread at its next wait.
    _stop: mpsc::Sender<()>,
}

impl std::fmt::Debug for LiveSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveSource")
            .field("platform", &self.platform)
            .field("max_age", &self.max_age)
            .finish_non_exhaustive()
    }
}

impl LiveSource {
    /// Reads `read` once now and then every `every` on a new thread.
    pub fn spawn(
        platform: Platform,
        every: Duration,
        read: impl FnMut() -> Result<Signals, SourceError> + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_timed(platform, every, Arc::new(std::time::Instant::now), read)
    }

    /// [`LiveSource::spawn`] with samples stamped and aged on `clock`.
    fn spawn_timed(
        platform: Platform,
        every: Duration,
        clock: Clock,
        mut read: impl FnMut() -> Result<Signals, SourceError> + Send + 'static,
    ) -> std::io::Result<Self> {
        let latest = Arc::new(Mutex::new(Latest {
            at: clock(),
            result: read(),
        }));
        let (stop, stopped) = mpsc::channel::<()>();
        let shared = Arc::clone(&latest);
        let stamp = Arc::clone(&clock);
        std::thread::Builder::new()
            .name("calls-microphone".into())
            .spawn(move || {
                // Ends when the source is dropped (the sender goes).
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(every) {
                    let result = read();
                    *shared.lock().unwrap_or_else(PoisonError::into_inner) = Latest {
                        at: stamp(),
                        result,
                    };
                }
            })?;
        Ok(Self {
            platform,
            latest,
            max_age: every * STALE_PERIODS,
            clock,
            _stop: stop,
        })
    }

    /// The latest sample as it stands at `now` (on the source's clock).
    fn sample_at(&self, now: std::time::Instant) -> Result<Signals, SourceError> {
        let latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        if now.saturating_duration_since(latest.at) > self.max_age {
            return Err(SourceError(FailureCode::new("source-stale")));
        }
        latest.result.clone()
    }
}

impl SignalSource for LiveSource {
    fn platform(&self) -> Platform {
        self.platform
    }

    fn sample(&mut self, _now: Instant) -> Result<Signals, SourceError> {
        self.sample_at((self.clock)())
    }
}

/// One input device as Core Audio describes it, for [`from_devices`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputDevice {
    /// The device also has output streams (a USB headset): its "running"
    /// may be playback alone.
    pub has_output: bool,
    /// `kAudioDevicePropertyDeviceIsRunningSomewhere` (unknown when it
    /// could not be read).
    pub running: Tri,
}

/// Whether some app records, from the input devices alone (macOS before
/// 14.2): an input-only device running is a yes; a running device that
/// also plays may be playing only, and an unreadable one may be running,
/// so either makes it unknown; nothing running is a no.
pub fn from_devices(devices: &[InputDevice]) -> Tri {
    if devices
        .iter()
        .any(|d| d.running == Tri::Known(true) && !d.has_output)
    {
        Tri::Known(true)
    } else if devices.iter().any(|d| d.running != Tri::Known(false)) {
        Tri::Unknown
    } else {
        Tri::Known(false)
    }
}

/// Whether some app records, from each process's state: one that records
/// is a yes; else one that could not be read makes it unknown; else no.
pub fn any_recording(states: impl IntoIterator<Item = Tri>) -> Tri {
    let mut unknown = false;
    for state in states {
        match state {
            Tri::Known(true) => return Tri::Known(true),
            Tri::Unknown => unknown = true,
            Tri::Known(false) => {}
        }
    }
    if unknown {
        Tri::Unknown
    } else {
        Tri::Known(false)
    }
}

/// [`Signals`] that say only whether some app records.
pub fn microphone(in_use: Tri) -> Signals {
    Signals {
        microphone_in_use: in_use,
        ..Signals::default()
    }
}
