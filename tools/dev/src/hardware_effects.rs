//! `deckpilot-dev hardware-effects`: a guided test of gestures, Run in
//! terminal and its key effects on a physical Stream Deck MK.2 with the real
//! agent (`docs/key-effects.md`, `docs/terminal.md`,
//! `docs/release-validation.md`).
//!
//! Like `hardware-test` it starts its own agent (the debug build, with
//! `--log-level debug`) on an isolated data directory with a dedicated
//! profile, then walks through the steps of the physical QA plan it covers
//! ([`STEPS`]: H02, H03, H05–H08, H12, H11; `docs/hardware-qa.md`). Each
//! step prints what to do and what to expect, waits for a line on stdin,
//! and is judged from what the agent reported: a step never passes on the
//! owner's "y" alone.
//!
//! "Reports" below is [`qa::probe_action`]: Clear Key Effect with its
//! defaults, an action meant for key presses that changes nothing, whose
//! `actionCompleted` event names the input.
//!
//! | Key | Label | Binding |
//! | --- | ----- | ------- |
//! | K1 | PRESS | Reports the press and the release |
//! | K2 | GESTURE | Reports a click, double click and long press (each its own name) |
//! | K3 | OK | Run in terminal `/bin/sh -c 'sleep 3; exit 0'`, key feedback `builtin:terminal-status` |
//! | K4 | FAIL | the same with `sleep 3; exit 42` |
//! | K5 | LONG | the same with `sleep 60` |
//! | K6 | CANCEL | Reports the press; this tool then stops K5's session with `terminateTerminal` (Terminals › Stop) |
//! | K7 | OVERLAP | the same as K3, pressed twice: two sessions of one key |
//!
//! Evidence, written to `<dir>/events.jsonl` (one JSON object per line,
//! `t_ms` since the tool started, `source` saying where it came from):
//!
//! - `ipc`: the agent's event stream on a desktop connection (`subscribe`:
//!   devices, actions, workflows, `terminalsChanged` with exit codes) and
//!   `watchKeyEffects` on the test page (the effect each key shows, as it
//!   changes: start, replacement, end);
//! - `agent-log`: lines of `agent-output.log` (recognised gestures, terminal
//!   sessions, key feedback, warnings and errors);
//! - `mock-device` (`--mock` only): every image the simulated MK.2 got
//!   (`inspectMockDevice`), i.e. effect frames and device writes;
//! - `tool`: what this tool did (step markers, answers, simulated input,
//!   the cancel it sent, process checks).
//!
//! A physical device reports neither its writes nor its input times, so
//! the tool turns on the agent's own counters (`DECKPILOT_PERF_STATS`,
//! `apps/agent/src/perf.rs`): one `agentPerf` event a second with the
//! agent-side times of input reads, dispatch, actions, frames and device
//! writes. Polled frames and the latency of simulated input exist with
//! `--mock` only; when the device shows an image is never measured.
//! Serials are hashed, terminal arguments other than the
//! test's own are replaced by their count, and no key or password is
//! written. The first line of `events.jsonl` is the run (`kind: "run"`:
//! run id, report format, wall-clock start); isolation, cleanup and
//! redaction are [`crate::hardware_qa`]'s.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deckpilot_core::gesture::{DEFAULT_DOUBLE_CLICK_MS, DEFAULT_LONG_PRESS_MS, KeyGestureSettings};
use deckpilot_core::key_effects::{
    CANCELLED_GREY, EffectSpec, FAILURE_RED, RUNNING_YELLOW, Rgb, SUCCESS_GREEN,
};
use deckpilot_core::{
    ActionParameters, BindingTarget, ControlBinding, DeviceLayout, LayoutId, ModuleSettings, Os,
    PageId, ParameterValue, Profile, Trigger,
};
use deckpilot_device::{ControlId, ControlInput, DeviceId, DeviceModelId, ModelCatalog};
use deckpilot_ipc::key_effects::KeyEffectEntry;
use deckpilot_ipc::terminal::TerminalSession;
use deckpilot_ipc::{
    AgentClient, AgentEvent, AgentPaths, AgentStatus, ClientKind, Request, Response, ServerMessage,
};
use deckpilot_modules::terminal;
use deckpilot_storage::crypto::Password;
use deckpilot_storage::vault::Vault;
use deckpilot_storage::{ConfigStore as _, DatabaseKey, Encryption, SqliteStore};
use serde::Serialize;

use crate::hardware_qa::{self as qa, Agent, Launch, MK2, PASSWORD, Run, hash_serial, redact_line};

/// The shell every terminal key runs, with literal arguments.
const SHELL: &str = "/bin/sh";

const PRESS_PRESSED: &str = "K1 PRESS pressed";
const PRESS_RELEASED: &str = "K1 PRESS released";
const CANCEL_PRESSED: &str = "K6 CANCEL pressed";

/// The terminal keys: label number, label, session title, arguments.
const OK: TerminalKey = TerminalKey {
    key: 3,
    label: "OK",
    title: "K3 OK",
    args: &["-c", "sleep 3; exit 0"],
};
const FAIL: TerminalKey = TerminalKey {
    key: 4,
    label: "FAIL",
    title: "K4 FAIL",
    args: &["-c", "sleep 3; exit 42"],
};
const LONG: TerminalKey = TerminalKey {
    key: 5,
    label: "LONG",
    title: "K5 LONG",
    args: &["-c", "sleep 60"],
};
const OVERLAP: TerminalKey = TerminalKey {
    key: 7,
    label: "OVERLAP",
    title: "K7 OVERLAP",
    args: &["-c", "sleep 3; exit 0"],
};
const TERMINAL_KEYS: [TerminalKey; 4] = [OK, FAIL, LONG, OVERLAP];

/// The steps, in the order they run. Ids are those of the physical QA
/// plan (`docs/hardware-qa.md`): H01 (detection), H04 (rendering), H09
/// (reconnect) and H10 (restart) are `hardware-test`'s.
const STEPS: [&str; 8] = ["H02", "H03", "H05", "H06", "H07", "H08", "H12", "H11"];

/// The agent's performance counters (`apps/agent/src/perf.rs`): on, and
/// the run id their lines carry.
const PERF_STATS_ENV: &str = "DECKPILOT_PERF_STATS";
const PERF_RUN_ENV: &str = "DECKPILOT_PERF_RUN";

/// What `ps` shows for K5's program while it runs.
const LONG_PROCESS: &str = "sleep 60";

/// H11 limits (`docs/key-effects.md`, "Limits"): a pulse frame at most
/// every 100 ms on average (less a margin), at most 60 key writes a
/// second, and a press handled well within a quarter of a second.
const MIN_PULSE_INTERVAL_MS: u64 = 90;
const MAX_WRITES_PER_SECOND: u64 = 60;
const MAX_MEDIAN_LATENCY_MS: u64 = 250;

#[derive(Debug, Clone, Copy)]
pub(crate) struct TerminalKey {
    key: u16,
    label: &'static str,
    title: &'static str,
    args: &'static [&'static str],
}

impl TerminalKey {
    fn action(self) -> String {
        format!("K{} {} run", self.key, self.label)
    }

    fn script(self) -> &'static str {
        self.args[1]
    }
}

/// A key's control (`K1` is index 0).
fn key(label_number: u16) -> ControlId {
    ControlId::Key {
        index: label_number - 1,
    }
}

// ---------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Source {
    Ipc,
    AgentLog,
    MockDevice,
    Tool,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Ipc => "ipc",
            Self::AgentLog => "agent-log",
            Self::MockDevice => "mock-device",
            Self::Tool => "tool",
        }
    }
}

/// One line of `events.jsonl`. Keys are label numbers (`K1` = 1).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Ev {
    /// The first line: which run, of which tool, in which format.
    Run {
        run: String,
        tool: String,
        format: u32,
        started_unix_ms: u64,
    },
    Step {
        step: String,
        phase: String,
    },
    Answer {
        step: String,
        answer: String,
    },
    SimulatedInput {
        key: u16,
        input: String,
    },
    State {
        connected: usize,
        page: Option<String>,
    },
    Device {
        device: String,
        model: String,
        state: String,
        page: Option<String>,
    },
    DeviceContext {
        device: Option<String>,
    },
    Action {
        name: String,
        status: String,
    },
    WorkflowStarted {
        execution: String,
        workflow: String,
    },
    WorkflowProgress {
        execution: String,
        completed: u32,
        total: u32,
    },
    WorkflowFinished {
        execution: String,
        state: String,
    },
    TerminalStarted {
        session: u64,
        title: String,
        program: String,
        args: String,
    },
    TerminalExited {
        session: u64,
        title: String,
        code: Option<i64>,
        signal: Option<String>,
        terminated: bool,
        duration_ms: u64,
    },
    /// The effect a key shows now changed (`watchKeyEffects`).
    KeyEffect {
        key: u16,
        instance: String,
        layer: String,
        effect: String,
        color: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        on_ms: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        off_ms: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cycle_ms: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ends_ms: Option<u64>,
        elapsed_ms: u64,
    },
    /// The key shows no effect any more.
    KeyEffectCleared {
        key: u16,
    },
    /// The effect `instance` on `key` ran out (derived from its `endsMs`:
    /// agents before #704 send no message when an effect ends by itself).
    KeyEffectExpired {
        key: u16,
        instance: String,
    },
    /// Images written to a key of the simulated device (`--mock`).
    Frame {
        key: u16,
        writes: u64,
        delta: u64,
        hash: Option<String>,
    },
    Gesture {
        key: Option<u16>,
        gesture: String,
    },
    /// One window of the agent's performance counters
    /// (`DECKPILOT_PERF_STATS`, `apps/agent/src/perf.rs`): agent-side
    /// counts and timings, never per event. `window_end_t_ms` places the
    /// window's end on this tool's `t_ms` through the wall clock
    /// (`unix_ms`), so to within the clocks' drift.
    AgentPerf {
        seq: u64,
        uptime_ms: u64,
        unix_ms: u64,
        window_ms: u64,
        window_end_t_ms: Option<u64>,
        counts: BTreeMap<String, u64>,
        timings: BTreeMap<String, PerfTiming>,
    },
    Log {
        level: String,
        line: String,
    },
    CancelRequested {
        sessions: Vec<u64>,
    },
    ProcessCheck {
        phase: String,
        matching: usize,
    },
    Notification,
    ShuttingDown {
        reason: String,
    },
    Event {
        name: String,
    },
    Error {
        message: String,
    },
}

/// A timing of one [`Ev::AgentPerf`] window, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct PerfTiming {
    pub n: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Rec {
    pub t_ms: u64,
    pub source: Source,
    #[serde(flatten)]
    pub ev: Ev,
}

impl Rec {
    fn line(&self) -> String {
        let mut json = serde_json::to_value(&self.ev).unwrap_or_default();
        if let Some(map) = json.as_object_mut() {
            map.remove("kind");
        }
        format!(
            "{:>7} ms  {:<11} {} {}",
            self.t_ms,
            self.source.name(),
            kind_of(&self.ev),
            json
        )
    }
}

fn kind_of(ev: &Ev) -> String {
    serde_json::to_value(ev)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_owned))
        .unwrap_or_default()
}

/// Every event of the session, in memory and in `events.jsonl`.
pub(crate) struct Recorder {
    start: Instant,
    recs: Mutex<Vec<Rec>>,
    out: Mutex<std::fs::File>,
    stop: AtomicBool,
    /// The effect instance each key shows now.
    effects: Mutex<BTreeMap<u16, String>>,
    /// Sessions that have not ended.
    running: Mutex<BTreeSet<u64>>,
    /// `(t_ms, cpu %, rss KiB)`.
    metrics: Mutex<Vec<(u64, f64, u64)>>,
}

impl Recorder {
    fn new(path: &Path, run: &Run) -> Result<Self, String> {
        let recorder = Self {
            start: run.start,
            recs: Mutex::new(Vec::new()),
            out: Mutex::new(std::fs::File::create(path).map_err(|e| e.to_string())?),
            stop: AtomicBool::new(false),
            effects: Mutex::new(BTreeMap::new()),
            running: Mutex::new(BTreeSet::new()),
            metrics: Mutex::new(Vec::new()),
        };
        recorder.push(
            Source::Tool,
            Ev::Run {
                run: run.id.clone(),
                tool: "hardware-effects".into(),
                format: qa::REPORT_FORMAT,
                started_unix_ms: run.started_unix_ms,
            },
        );
        Ok(recorder)
    }

    fn now(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn push(&self, source: Source, ev: Ev) {
        let rec = Rec {
            t_ms: self.now(),
            source,
            ev,
        };
        if let Ok(line) = serde_json::to_string(&rec) {
            let mut out = self.out.lock().expect("events file");
            let _ = writeln!(out, "{line}");
        }
        self.recs.lock().expect("events").push(rec);
    }

    fn since(&self, t_ms: u64) -> Vec<Rec> {
        self.recs
            .lock()
            .expect("events")
            .iter()
            .filter(|r| r.t_ms >= t_ms)
            .cloned()
            .collect()
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------

/// `model#serial` with the serial hashed.
fn device_name(device: &DeviceId) -> String {
    format!("{}#{}", device.model, hash_serial(&device.serial))
}

/// The arguments of a session as written to the events: the test's own
/// (harmless) ones verbatim, any others only counted.
pub(crate) fn redact_args(args: &[String]) -> String {
    let known = TERMINAL_KEYS
        .iter()
        .any(|k| k.args.len() == args.len() && k.args.iter().zip(args).all(|(a, b)| a == b));
    if known {
        args.join(" ")
    } else {
        format!("<{} arguments redacted>", args.len())
    }
}

fn redact_program(program: &str) -> String {
    if program == SHELL {
        program.to_owned()
    } else {
        Path::new(program)
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    }
}

fn redact_title(title: &str) -> String {
    if TERMINAL_KEYS.iter().any(|k| k.title == title) {
        title.to_owned()
    } else {
        "<title redacted>".to_owned()
    }
}

// ---------------------------------------------------------------------
// The agent's event stream (IPC)
// ---------------------------------------------------------------------

fn hex(rgb: Rgb) -> String {
    let [r, g, b] = rgb.0;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn effect_event(entry: &KeyEffectEntry) -> Option<Ev> {
    let ControlId::Key { index } = entry.control else {
        return None;
    };
    let layer = serde_json::to_value(entry.layer)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    let (effect, color, count, on_ms, off_ms, cycle_ms) = match entry.spec {
        EffectSpec::Pulse {
            color, cycle_ms, ..
        } => ("pulse", color, None, None, None, Some(cycle_ms)),
        EffectSpec::Flash {
            color,
            count,
            on_ms,
            off_ms,
            ..
        } => ("flash", color, Some(count), Some(on_ms), Some(off_ms), None),
        EffectSpec::Solid { color, .. } => ("solid", color, None, None, None, None),
    };
    Some(Ev::KeyEffect {
        key: index + 1,
        instance: entry.instance.clone(),
        layer,
        effect: effect.into(),
        color: hex(color),
        count,
        on_ms,
        off_ms,
        cycle_ms,
        ends_ms: entry.ends_ms,
        elapsed_ms: entry.elapsed_ms,
    })
}

/// What the stream saw so far, to turn whole lists into changes.
#[derive(Default)]
struct Tracker {
    devices: BTreeMap<String, (String, Option<String>)>,
    sessions: BTreeMap<u64, bool>,
}

impl Tracker {
    fn status(&mut self, rec: &Recorder, status: &AgentStatus) {
        for device in &status.devices {
            qa::note_serial(&device.id.serial);
        }
        let connected: Vec<_> = status
            .devices
            .iter()
            .filter(|d| d.state == deckpilot_device::ConnectionState::Connected)
            .collect();
        rec.push(
            Source::Ipc,
            Ev::State {
                connected: connected.len(),
                page: connected.first().and_then(|d| d.page.clone()),
            },
        );
        for device in &status.devices {
            let name = device_name(&device.id);
            let state = format!("{:?}", device.state).to_lowercase();
            let now = (state.clone(), device.page.clone());
            if self.devices.get(&name) != Some(&now) {
                self.devices.insert(name.clone(), now);
                rec.push(
                    Source::Ipc,
                    Ev::Device {
                        device: name,
                        model: device.model_name.clone(),
                        state,
                        page: device.page.clone(),
                    },
                );
            }
        }
    }

    fn terminals(&mut self, rec: &Recorder, sessions: &[TerminalSession]) {
        for session in sessions {
            let title = redact_title(&session.title);
            if let std::collections::btree_map::Entry::Vacant(entry) =
                self.sessions.entry(session.id)
            {
                entry.insert(false);
                rec.running.lock().expect("running").insert(session.id);
                rec.push(
                    Source::Ipc,
                    Ev::TerminalStarted {
                        session: session.id,
                        title: title.clone(),
                        program: redact_program(&session.program),
                        args: redact_args(&session.args),
                    },
                );
            }
            if let Some(exit) = &session.exit
                && self.sessions.insert(session.id, true) == Some(false)
            {
                rec.running.lock().expect("running").remove(&session.id);
                rec.push(
                    Source::Ipc,
                    Ev::TerminalExited {
                        session: session.id,
                        title,
                        code: exit.code,
                        signal: exit.signal.clone(),
                        terminated: exit.terminated,
                        duration_ms: exit.ended_at.saturating_sub(session.started_at),
                    },
                );
            }
        }
    }
}

/// When each key's effect ends by itself: `(instance, deadline)`.
type Deadlines = BTreeMap<u16, (String, Instant)>;

fn effects_changed(rec: &Recorder, effects: &[KeyEffectEntry], deadlines: &mut Deadlines) {
    let now: BTreeMap<u16, &KeyEffectEntry> = effects
        .iter()
        .filter_map(|e| match e.control {
            ControlId::Key { index } => Some((index + 1, e)),
            _ => None,
        })
        .collect();
    let mut shown = rec.effects.lock().expect("effects");
    let gone: Vec<u16> = shown
        .keys()
        .filter(|k| !now.contains_key(k))
        .copied()
        .collect();
    for key in gone {
        shown.remove(&key);
        rec.push(Source::Ipc, Ev::KeyEffectCleared { key });
    }
    deadlines.clear();
    for (key, entry) in now {
        if let Some(ends) = entry.ends_ms {
            let left = Duration::from_millis(ends.saturating_sub(entry.elapsed_ms));
            deadlines.insert(key, (entry.instance.clone(), Instant::now() + left));
        }
        if shown.get(&key) != Some(&entry.instance) {
            shown.insert(key, entry.instance.clone());
            if let Some(ev) = effect_event(entry) {
                rec.push(Source::Ipc, ev);
            }
        }
    }
}

/// Effects whose time is up, from their `endsMs` (agents before #704 send
/// no message when an effect ends by itself).
fn expire(rec: &Recorder, deadlines: &mut Deadlines) {
    let now = Instant::now();
    let due: Vec<u16> = deadlines
        .iter()
        .filter(|(_, (_, deadline))| *deadline <= now)
        .map(|(key, _)| *key)
        .collect();
    let mut shown = rec.effects.lock().expect("effects");
    for key in due {
        let Some((instance, _)) = deadlines.remove(&key) else {
            continue;
        };
        if shown.get(&key) == Some(&instance) {
            shown.remove(&key);
            rec.push(Source::Ipc, Ev::KeyEffectExpired { key, instance });
        }
    }
}

fn agent_event(rec: &Arc<Recorder>, tracker: &mut Tracker, event: AgentEvent, ctx: &IpcContext) {
    let ev = match event {
        AgentEvent::State { status } => {
            tracker.status(rec, &status);
            return;
        }
        AgentEvent::TerminalsChanged { sessions } => {
            tracker.terminals(rec, &sessions);
            return;
        }
        AgentEvent::ActionCompleted { name, status, .. } => {
            if name == CANCEL_PRESSED {
                tokio::spawn(cancel_long(rec.clone(), ctx.paths.clone(), ctx.agent_pid));
            }
            Ev::Action {
                name,
                status: format!("{status:?}").to_lowercase(),
            }
        }
        AgentEvent::ExecutionStarted { execution } => Ev::WorkflowStarted {
            execution: execution.id.to_string(),
            workflow: execution.workflow_name,
        },
        AgentEvent::ExecutionProgress {
            execution,
            completed,
            total,
            ..
        } => Ev::WorkflowProgress {
            execution: execution.to_string(),
            completed,
            total,
        },
        AgentEvent::ExecutionFinished { execution } => Ev::WorkflowFinished {
            execution: execution.id.to_string(),
            state: format!("{:?}", execution.state).to_lowercase(),
        },
        AgentEvent::DeviceContextChanged { device } => Ev::DeviceContext {
            device: device.as_ref().map(device_name),
        },
        AgentEvent::Notification { .. } => Ev::Notification,
        AgentEvent::ShuttingDown { reason } => Ev::ShuttingDown {
            reason: reason.map_or_else(|| "unknown".into(), |r| format!("{r:?}")),
        },
        other => Ev::Event {
            name: kind_name(&other),
        },
    };
    rec.push(Source::Ipc, ev);
}

/// An event's name on the wire, e.g. `profileChanged`.
fn kind_name(event: &AgentEvent) -> String {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
        .unwrap_or_else(|| "event".into())
}

struct IpcContext {
    paths: AgentPaths,
    agent_pid: u32,
    device: DeviceId,
    layout: LayoutId,
    page: PageId,
}

/// Records the event stream and the test page's effects until stopped.
async fn ipc_loop(rec: Arc<Recorder>, ctx: IpcContext) -> Result<(), String> {
    let mut client = AgentClient::connect(&ctx.paths, ClientKind::Desktop)
        .await
        .map_err(|e| e.to_string())?;
    client.subscribe().await.map_err(|e| e.to_string())?;
    let initial = client
        .watch_key_effects(ctx.device.clone(), ctx.layout, ctx.page)
        .await
        .map_err(|e| e.to_string())?;
    let mut deadlines = Deadlines::new();
    effects_changed(&rec, &initial, &mut deadlines);
    let mut tracker = Tracker::default();
    if let Response::TerminalSessions { sessions } = client
        .request(Request::ListTerminals)
        .await
        .map_err(|e| e.to_string())?
    {
        tracker.terminals(&rec, &sessions);
    }
    rec.push(
        Source::Tool,
        Ev::Event {
            name: "watching".into(),
        },
    );
    let (_writer, mut messages) = client.split();
    while !rec.stopped() {
        expire(&rec, &mut deadlines);
        match tokio::time::timeout(Duration::from_millis(20), messages.recv()).await {
            Err(_) => {}
            Ok(None) => return Err("the event stream ended".into()),
            Ok(Some(Err(error))) => return Err(error.to_string()),
            Ok(Some(Ok(message))) => match message {
                ServerMessage::Event { event } => agent_event(&rec, &mut tracker, event, &ctx),
                ServerMessage::KeyEffects { effects, .. } => {
                    effects_changed(&rec, &effects, &mut deadlines);
                }
                ServerMessage::Error { error, .. } => rec.push(
                    Source::Ipc,
                    Ev::Error {
                        message: error.message,
                    },
                ),
                _ => {}
            },
        }
    }
    Ok(())
}

/// K6: stops every running session of K5 as Terminals › Stop does, and
/// checks that its `sleep 60` is gone.
async fn cancel_long(rec: Arc<Recorder>, paths: AgentPaths, agent_pid: u32) {
    let result: Result<(), String> = async {
        let mut client = AgentClient::connect(&paths, ClientKind::Desktop)
            .await
            .map_err(|e| e.to_string())?;
        let Response::TerminalSessions { sessions } = client
            .request(Request::ListTerminals)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Err("listTerminals: unexpected answer".into());
        };
        let long: Vec<u64> = sessions
            .iter()
            .filter(|s| s.running() && s.title == LONG.title)
            .map(|s| s.id)
            .collect();
        rec.push(
            Source::Tool,
            Ev::ProcessCheck {
                phase: "before cancel".into(),
                matching: long_processes(agent_pid),
            },
        );
        for session in &long {
            client
                .request(Request::TerminateTerminal { session: *session })
                .await
                .map_err(|e| e.to_string())?;
        }
        rec.push(Source::Tool, Ev::CancelRequested { sessions: long });
        tokio::time::sleep(Duration::from_millis(1500)).await;
        rec.push(
            Source::Tool,
            Ev::ProcessCheck {
                phase: "after cancel".into(),
                matching: long_processes(agent_pid),
            },
        );
        Ok(())
    }
    .await;
    if let Err(message) = result {
        rec.push(Source::Tool, Ev::Error { message });
    }
}

// ---------------------------------------------------------------------
// Processes and metrics
// ---------------------------------------------------------------------

/// `ps -axo pid=,ppid=,command=` as `(pid, ppid, command)`.
pub(crate) fn parse_process_table(text: &str) -> Vec<(u32, u32, String)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let process = parts.next()?.parse().ok()?;
            let parent = parts.next()?.parse().ok()?;
            Some((process, parent, parts.collect::<Vec<_>>().join(" ")))
        })
        .collect()
}

/// How many descendants of `root` have `needle` in their command line.
pub(crate) fn descendants_matching(table: &[(u32, u32, String)], root: u32, needle: &str) -> usize {
    let mut family = BTreeSet::from([root]);
    loop {
        let before = family.len();
        for (pid, ppid, _) in table {
            if family.contains(ppid) {
                family.insert(*pid);
            }
        }
        if family.len() == before {
            break;
        }
    }
    table
        .iter()
        .filter(|(pid, _, command)| {
            *pid != root && family.contains(pid) && command.contains(needle)
        })
        .count()
}

fn long_processes(agent_pid: u32) -> usize {
    Command::new("ps")
        .args(["-axo", "pid=,ppid=,command="])
        .output()
        .map_or(0, |out| {
            descendants_matching(
                &parse_process_table(&String::from_utf8_lossy(&out.stdout)),
                agent_pid,
                LONG_PROCESS,
            )
        })
}

/// `ps -o %cpu=,rss=` as `(cpu %, rss KiB)`.
pub(crate) fn parse_ps_sample(text: &str) -> Option<(f64, u64)> {
    let mut parts = text.split_whitespace();
    let cpu = parts.next()?.replace(',', ".").parse().ok()?;
    let rss = parts.next()?.parse().ok()?;
    Some((cpu, rss))
}

/// Samples the agent's CPU and memory once a second into `metrics.tsv`.
fn spawn_metrics(rec: Arc<Recorder>, pid: u32, path: PathBuf) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Ok(mut file) = std::fs::File::create(path) else {
            return;
        };
        let _ = writeln!(file, "t_ms\tcpu_percent\trss_kib");
        while !rec.stopped() {
            let output = Command::new("ps")
                .args(["-o", "%cpu=,rss=", "-p", &pid.to_string()])
                .output();
            if let Ok(output) = output
                && let Some((cpu, rss)) = parse_ps_sample(&String::from_utf8_lossy(&output.stdout))
            {
                let t = rec.now();
                let _ = writeln!(file, "{t}\t{cpu:.1}\t{rss}");
                rec.metrics.lock().expect("metrics").push((t, cpu, rss));
            }
            sleep_unless_stopped(&rec, Duration::from_secs(1));
        }
    })
}

fn sleep_unless_stopped(rec: &Recorder, duration: Duration) {
    let until = Instant::now() + duration;
    while !rec.stopped() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---------------------------------------------------------------------
// The agent's log
// ---------------------------------------------------------------------

/// What a line of the agent's output tells about the test, if anything.
pub(crate) fn classify_log_line(line: &str, serials: &[String]) -> Option<Ev> {
    let level = ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"]
        .into_iter()
        .find(|level| line.split_whitespace().take(3).any(|w| w == *level))?;
    if let Some(at) = line.find(": gesture device=") {
        let fields = &line[at..];
        let key = fields
            .split("control=key ")
            .nth(1)
            .and_then(|rest| {
                rest.split(|c: char| !c.is_ascii_digit())
                    .next()?
                    .parse::<u16>()
                    .ok()
            })
            .map(|index| index + 1);
        let gesture = fields
            .split("gesture=")
            .nth(1)?
            .split_whitespace()
            .next()?
            .to_owned();
        return Some(Ev::Gesture { key, gesture });
    }
    let relevant = matches!(level, "WARN" | "ERROR")
        || [
            "terminal session",
            "key feedback",
            "the key does not show",
            "key effect",
            "input ignored",
            "stale gesture",
        ]
        .iter()
        .any(|needle| line.contains(needle));
    relevant.then(|| {
        let mut text = redact_line(line.trim(), serials);
        if text.len() > 300 {
            let mut end = 300;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        Ev::Log {
            level: level.to_lowercase(),
            line: text,
        }
    })
}

/// A line of the agent's performance counters for the run `run`, as an
/// [`Ev::AgentPerf`] (`started_unix_ms`: this tool's start, to place the
/// window on its `t_ms`). Lines of another run, or that do not parse, are
/// `None`.
pub(crate) fn parse_perf_line(line: &str, run: &str, started_unix_ms: u64) -> Option<Ev> {
    let fields = line.split_once("deckpilot_agent::perf: perf ")?.1.trim();
    let mut values: BTreeMap<&str, &str> = BTreeMap::new();
    for field in fields.split_whitespace() {
        let (key, value) = field.split_once('=')?;
        values.insert(key, value);
    }
    if values.get("run") != Some(&run) {
        return None;
    }
    let number = |key: &str| values.get(key)?.parse::<u64>().ok();
    let (seq, uptime_ms, unix_ms, window_ms) = (
        number("seq")?,
        number("uptime_ms")?,
        number("unix_ms")?,
        number("window_ms")?,
    );
    let mut counts = BTreeMap::new();
    let mut timings = BTreeMap::new();
    for (key, value) in &values {
        if matches!(*key, "run" | "seq" | "uptime_ms" | "unix_ms" | "window_ms") {
            continue;
        }
        if let Ok(n) = value.parse::<u64>() {
            counts.insert((*key).to_owned(), n);
        } else if let Some(timing) = parse_perf_timing(value) {
            timings.insert((*key).to_owned(), timing);
        }
    }
    Some(Ev::AgentPerf {
        seq,
        uptime_ms,
        unix_ms,
        window_ms,
        window_end_t_ms: unix_ms.checked_sub(started_unix_ms),
        counts,
        timings,
    })
}

/// `n:3,p50:120us,p95:300us,max:400us`; `-` (no sample) is `None`.
fn parse_perf_timing(value: &str) -> Option<PerfTiming> {
    let mut parts: BTreeMap<&str, u64> = BTreeMap::new();
    for part in value.split(',') {
        let (key, number) = part.split_once(':')?;
        parts.insert(key, number.trim_end_matches("us").parse().ok()?);
    }
    Some(PerfTiming {
        n: *parts.get("n")?,
        p50_us: *parts.get("p50")?,
        p95_us: *parts.get("p95")?,
        max_us: *parts.get("max")?,
    })
}

/// Follows `agent-output.log` (the agent's stderr) until stopped.
fn spawn_log_tail(rec: Arc<Recorder>, path: PathBuf, run: Run) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut position = 0;
        let mut partial = String::new();
        loop {
            let stopping = rec.stopped();
            if let Ok(mut file) = std::fs::File::open(&path)
                && file.seek(std::io::SeekFrom::Start(position)).is_ok()
            {
                let mut bytes = Vec::new();
                if let Ok(read) = file.read_to_end(&mut bytes) {
                    position += read as u64;
                    partial.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(end) = partial.find('\n') {
                        let line: String = partial.drain(..=end).collect();
                        if let Some(ev) = parse_perf_line(&line, &run.id, run.started_unix_ms) {
                            rec.push(Source::AgentLog, ev);
                        } else if let Some(ev) = classify_log_line(&line, &qa::known_serials()) {
                            rec.push(Source::AgentLog, ev);
                        }
                    }
                }
            }
            if stopping {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })
}

// ---------------------------------------------------------------------
// The simulated device (`--mock`)
// ---------------------------------------------------------------------

/// Records every image the simulated MK.2's keys get.
fn spawn_frames(
    rec: Arc<Recorder>,
    paths: AgentPaths,
    device: DeviceId,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let result: Result<(), String> = qa::runtime().block_on(async {
            let mut client = AgentClient::connect(&paths, ClientKind::Other)
                .await
                .map_err(|e| e.to_string())?;
            let mut writes: BTreeMap<u16, u64> = BTreeMap::new();
            let mut first = true;
            while !rec.stopped() {
                let response = client
                    .request(Request::InspectMockDevice {
                        device: device.clone(),
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if let Response::MockDevice { inspection } = response {
                    for frame in &inspection.frames {
                        let ControlId::Key { index } = frame.control else {
                            continue;
                        };
                        let key = index + 1;
                        let before = writes.insert(key, frame.writes);
                        if !first && before != Some(frame.writes) {
                            rec.push(
                                Source::MockDevice,
                                Ev::Frame {
                                    key,
                                    writes: frame.writes,
                                    delta: frame.writes.saturating_sub(before.unwrap_or(0)),
                                    hash: frame.hash.clone(),
                                },
                            );
                        }
                    }
                    first = false;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok(())
        });
        if let Err(message) = result {
            rec.push(Source::MockDevice, Ev::Error { message });
        }
    })
}

/// The effects on the test page now, from a watch of its own (the
/// agent's answer, not what this tool derived).
fn fresh_effects(
    paths: &AgentPaths,
    device: &DeviceId,
    layout: LayoutId,
    page: PageId,
) -> Result<Vec<KeyEffectEntry>, String> {
    qa::runtime().block_on(async {
        let mut client = AgentClient::connect(paths, ClientKind::Desktop)
            .await
            .map_err(|e| e.to_string())?;
        client
            .watch_key_effects(device.clone(), layout, page)
            .await
            .map_err(|e| e.to_string())
    })
}

/// The hash of each key's image on the simulated device now.
fn mock_hashes(agent: &Agent, device: &DeviceId) -> BTreeMap<u16, Option<String>> {
    match agent.request(Request::InspectMockDevice {
        device: device.clone(),
    }) {
        Ok(Response::MockDevice { inspection }) => inspection
            .frames
            .iter()
            .filter_map(|f| match f.control {
                ControlId::Key { index } => Some((index + 1, f.hash.clone())),
                _ => None,
            })
            .collect(),
        _ => BTreeMap::new(),
    }
}

/// Simulated input over one connection, each stamped when it is sent.
struct Simulator {
    runtime: tokio::runtime::Runtime,
    client: AgentClient,
    device: DeviceId,
}

impl Simulator {
    fn connect(paths: &AgentPaths, device: DeviceId) -> Result<Self, String> {
        let runtime = qa::runtime();
        let client = runtime
            .block_on(AgentClient::connect(paths, ClientKind::Other))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            runtime,
            client,
            device,
        })
    }

    fn input(&mut self, rec: &Recorder, label_number: u16, input: ControlInput) {
        rec.push(
            Source::Tool,
            Ev::SimulatedInput {
                key: label_number,
                input: match input {
                    ControlInput::Press => "press".into(),
                    ControlInput::Release => "release".into(),
                    other => format!("{other:?}").to_lowercase(),
                },
            },
        );
        let request = Request::SimulateInput {
            device: self.device.clone(),
            control: key(label_number),
            input,
        };
        if let Err(error) = self.runtime.block_on(self.client.request(request)) {
            rec.push(
                Source::Tool,
                Ev::Error {
                    message: format!("simulateInput: {error}"),
                },
            );
        }
    }

    fn hold(&mut self, rec: &Recorder, label_number: u16, held: Duration) {
        self.input(rec, label_number, ControlInput::Press);
        std::thread::sleep(held);
        self.input(rec, label_number, ControlInput::Release);
    }

    fn tap(&mut self, rec: &Recorder, label_number: u16) {
        self.hold(rec, label_number, Duration::from_millis(60));
    }
}

// ---------------------------------------------------------------------
// Evidence and verdicts
// ---------------------------------------------------------------------

/// What the agent's events say about a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Evidence {
    /// Everything expected was observed.
    Matches(Vec<String>),
    /// Something expected was not observed (yet).
    Missing(String, Vec<String>),
    /// An observation contradicts the expectation.
    Contradicts(String, Vec<String>),
}

impl Evidence {
    fn lines(&self) -> &[String] {
        match self {
            Self::Matches(l) | Self::Missing(_, l) | Self::Contradicts(_, l) => l,
        }
    }

    fn settled(&self) -> bool {
        !matches!(self, Self::Missing(..))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Yes,
    No,
    Skip,
    /// A bare Enter.
    Continue,
}

/// A line typed at a prompt; `None` when it is none of the answers.
pub(crate) fn parse_answer(line: &str) -> Option<Answer> {
    match line.trim().to_lowercase().as_str() {
        "y" | "yes" => Some(Answer::Yes),
        "n" | "no" => Some(Answer::No),
        "skip" | "s" => Some(Answer::Skip),
        "" => Some(Answer::Continue),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Pass,
    Fail,
    Inconclusive,
}

impl Verdict {
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Inconclusive => "INCONCLUSIVE",
        }
    }
}

/// A step's result from the owner's answer (`None`: nothing to look at)
/// and the agent's evidence. The owner's "y" never passes a step alone.
/// `auto`: the tool answered (`--mock` without `--interactive`), so no one
/// looked and the reason does not say anyone confirmed.
pub(crate) fn verdict(
    answer: Option<Answer>,
    evidence: &Evidence,
    auto: bool,
) -> (Verdict, String) {
    match (answer, evidence) {
        (Some(Answer::Yes), Evidence::Matches(_)) if auto => (
            Verdict::Pass,
            "the agent's events match (simulated device; the visual check was answered \
             automatically, no one looked)"
                .into(),
        ),
        (Some(Answer::Skip), _) => (Verdict::Inconclusive, "skipped by the owner".into()),
        (Some(Answer::No), _) => (
            Verdict::Fail,
            "the owner saw something other than expected".into(),
        ),
        (_, Evidence::Contradicts(why, _)) => (Verdict::Fail, why.clone()),
        (_, Evidence::Missing(why, _)) => (
            Verdict::Inconclusive,
            format!("no matching agent evidence: {why}"),
        ),
        (Some(Answer::Yes), Evidence::Matches(_)) => (
            Verdict::Pass,
            "confirmed by the owner and the agent's events".into(),
        ),
        (_, Evidence::Matches(_)) => (Verdict::Pass, "the agent's events match".into()),
    }
}

fn actions<'a>(recs: &'a [Rec], prefix: &str) -> Vec<&'a Rec> {
    recs.iter()
        .filter(|r| matches!(&r.ev, Ev::Action { name, .. } if name.starts_with(prefix)))
        .collect()
}

fn action_name(rec: &Rec) -> &str {
    match &rec.ev {
        Ev::Action { name, .. } => name,
        _ => "",
    }
}

fn lines(recs: &[&Rec]) -> Vec<String> {
    recs.iter().map(|r| r.line()).collect()
}

/// H02: K1's press and release, in that order.
pub(crate) fn press_release(recs: &[Rec]) -> Evidence {
    let seen = actions(recs, "K1 ");
    let evidence = lines(&seen);
    let pressed = seen.iter().position(|r| action_name(r) == PRESS_PRESSED);
    let released = seen.iter().rposition(|r| action_name(r) == PRESS_RELEASED);
    match (pressed, released) {
        (Some(p), Some(r)) if p < r => Evidence::Matches(evidence),
        (Some(_), Some(_)) => {
            Evidence::Contradicts("release reported before press".into(), evidence)
        }
        (None, _) => Evidence::Missing(format!("no `{PRESS_PRESSED}` action"), evidence),
        (_, None) => Evidence::Missing(format!("no `{PRESS_RELEASED}` action"), evidence),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GestureKind {
    Single,
    Double,
    Long,
}

impl GestureKind {
    fn action(self) -> &'static str {
        match self {
            Self::Single => "K2 GESTURE single",
            Self::Double => "K2 GESTURE double",
            Self::Long => "K2 GESTURE long",
        }
    }

    /// The engine's name (`deckpilot_core::gesture::Gesture`).
    fn engine(self) -> &'static str {
        match self {
            Self::Single => "Click",
            Self::Double => "DoubleClick",
            Self::Long => "LongPress",
        }
    }
}

/// H03: exactly the expected gesture's action ran on K2 (and the agent's
/// log, when it has the line, recognised that gesture).
pub(crate) fn gesture(recs: &[Rec], expected: GestureKind) -> Evidence {
    let ran = actions(recs, "K2 ");
    let recognised: Vec<&Rec> = recs
        .iter()
        .filter(|r| matches!(&r.ev, Ev::Gesture { key: Some(2), .. }))
        .collect();
    let mut evidence = lines(&ran);
    evidence.extend(lines(&recognised));
    let names: Vec<&str> = ran.iter().map(|r| action_name(r)).collect();
    if names.is_empty() {
        return Evidence::Missing(format!("no `{}` action", expected.action()), evidence);
    }
    if names != [expected.action()] {
        return Evidence::Contradicts(
            format!("expected only `{}`, got {names:?}", expected.action()),
            evidence,
        );
    }
    let wrong = recognised
        .iter()
        .any(|r| matches!(&r.ev, Ev::Gesture { gesture, .. } if gesture != expected.engine()));
    if wrong {
        return Evidence::Contradicts(
            format!(
                "the agent's log recognised another gesture than {}",
                expected.engine()
            ),
            evidence,
        );
    }
    Evidence::Matches(evidence)
}

/// How a terminal key's session is expected to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    Code(i64),
    Cancelled,
}

/// The sessions with `title`: each start and its exit, if seen.
fn sessions_titled<'a>(recs: &'a [Rec], title: &str) -> Vec<(&'a Rec, Option<&'a Rec>)> {
    recs.iter()
        .filter_map(|r| match &r.ev {
            Ev::TerminalStarted {
                session, title: t, ..
            } if t == title => {
                let exit = recs.iter().find(
                    |e| matches!(&e.ev, Ev::TerminalExited { session: s, .. } if s == session),
                );
                Some((r, exit))
            }
            _ => None,
        })
        .collect()
}

/// What a key showed: its effects as they changed.
fn timeline(recs: &[Rec], key: u16) -> Vec<&Rec> {
    recs.iter()
        .filter(|r| {
            matches!(&r.ev, Ev::KeyEffect { key: k, .. }
                | Ev::KeyEffectCleared { key: k }
                | Ev::KeyEffectExpired { key: k, .. } if *k == key)
        })
        .collect()
}

fn is_effect(rec: &Rec, kind: &str, colour: Rgb) -> bool {
    matches!(&rec.ev, Ev::KeyEffect { effect, color, .. } if effect == kind && *color == hex(colour))
}

/// The key's effect ended (cleared, or ran out).
fn is_end(rec: Option<&&Rec>) -> bool {
    matches!(
        rec.map(|r| &r.ev),
        Some(Ev::KeyEffectCleared { .. } | Ev::KeyEffectExpired { .. })
    )
}

fn is_flash(rec: &Rec) -> bool {
    matches!(&rec.ev, Ev::KeyEffect { effect, .. } if effect == "flash")
}

fn exit_problem(exit: &Rec, ending: Ending) -> Option<String> {
    let Ev::TerminalExited {
        code, terminated, ..
    } = &exit.ev
    else {
        return Some("not an exit".into());
    };
    match ending {
        Ending::Code(want) if *code == Some(want) && !terminated => None,
        Ending::Code(want) => Some(format!(
            "expected exit code {want}, got code {code:?} (stopped: {terminated})"
        )),
        Ending::Cancelled if *terminated => None,
        Ending::Cancelled => Some(format!(
            "expected a stopped session, it exited by itself (code {code:?})"
        )),
    }
}

/// Frames the simulated device got on `key` (none on hardware).
fn frame_note(recs: &[Rec], key: u16) -> Option<String> {
    let writes: u64 = recs
        .iter()
        .filter_map(|r| match &r.ev {
            Ev::Frame { key: k, delta, .. } if *k == key => Some(*delta),
            _ => None,
        })
        .sum();
    (writes > 0).then(|| format!("(mock-device) K{key} got {writes} images during the step"))
}

/// H05, H06: one session of `terminal`'s key that ends as `ending`;
/// the key pulses yellow while it runs, then flashes `colour` `flashes`
/// times, then shows its own image (no effect left).
pub(crate) fn terminal_journey(
    recs: &[Rec],
    terminal: TerminalKey,
    ending: Ending,
    colour: Rgb,
    flashes: u8,
) -> Evidence {
    let sessions = sessions_titled(recs, terminal.title);
    let shown = timeline(recs, terminal.key);
    let mut evidence: Vec<String> = sessions
        .iter()
        .flat_map(|(s, e)| std::iter::once(*s).chain(*e))
        .map(Rec::line)
        .collect();
    evidence.extend(lines(&shown));
    evidence.extend(frame_note(recs, terminal.key));
    let Some((_, exit)) = sessions.first() else {
        return Evidence::Missing(
            format!("no terminal session titled `{}`", terminal.title),
            evidence,
        );
    };
    if sessions.len() > 1 {
        return Evidence::Contradicts(
            format!(
                "{} sessions of K{}: press it once per step",
                sessions.len(),
                terminal.key
            ),
            evidence,
        );
    }
    let Some(exit) = exit else {
        return Evidence::Missing("the session has not ended".into(), evidence);
    };
    if let Some(problem) = exit_problem(exit, ending) {
        return Evidence::Contradicts(problem, evidence);
    }
    let Some(first) = shown.iter().position(|r| is_flash(r)) else {
        return Evidence::Missing(
            format!("no result flash on K{} (watchKeyEffects)", terminal.key),
            evidence,
        );
    };
    if !shown[..first]
        .iter()
        .any(|r| is_effect(r, "pulse", RUNNING_YELLOW))
    {
        return Evidence::Contradicts("no yellow pulse before the result".into(), evidence);
    }
    for rec in &shown[first..] {
        if let Ev::KeyEffect {
            effect,
            color,
            count,
            ..
        } = &rec.ev
            && (effect != "flash" || *color != hex(colour) || *count != Some(flashes))
        {
            return Evidence::Contradicts(
                format!(
                    "after the result K{} showed {effect} {color} ×{count:?}, expected only flash {} ×{flashes}",
                    terminal.key,
                    hex(colour)
                ),
                evidence,
            );
        }
    }
    if !is_end(shown.last()) {
        return Evidence::Missing("the result flash has not ended".into(), evidence);
    }
    Evidence::Matches(evidence)
}

/// H07: K5's session was stopped through K6 (the tool's `terminateTerminal`),
/// its `sleep 60` is gone, and the key flashed grey twice.
pub(crate) fn cancelled(recs: &[Rec]) -> Evidence {
    let journey = terminal_journey(recs, LONG, Ending::Cancelled, CANCELLED_GREY, 2);
    let extra: Vec<&Rec> = recs
        .iter()
        .filter(|r| {
            matches!(&r.ev, Ev::CancelRequested { .. } | Ev::ProcessCheck { .. })
                || action_name(r) == CANCEL_PRESSED
        })
        .collect();
    let mut evidence = journey.lines().to_vec();
    evidence.extend(lines(&extra));
    let requested = extra
        .iter()
        .any(|r| matches!(&r.ev, Ev::CancelRequested { sessions } if !sessions.is_empty()));
    let check = |phase: &str| {
        extra.iter().find_map(|r| match &r.ev {
            Ev::ProcessCheck { phase: p, matching } if p == phase => Some(*matching),
            _ => None,
        })
    };
    match journey {
        Evidence::Contradicts(why, _) => return Evidence::Contradicts(why, evidence),
        Evidence::Missing(why, _) if requested => return Evidence::Missing(why, evidence),
        _ => {}
    }
    if !requested {
        return Evidence::Missing(
            "K6 did not stop a running K5 session (press K5, then K6 while it pulses)".into(),
            evidence,
        );
    }
    match (check("before cancel"), check("after cancel")) {
        (_, Some(after)) if after > 0 => Evidence::Contradicts(
            format!("{after} `{LONG_PROCESS}` process(es) still run after the cancel"),
            evidence,
        ),
        (Some(0) | None, _) => Evidence::Missing(
            format!("no `{LONG_PROCESS}` process of the agent was seen before the cancel"),
            evidence,
        ),
        (Some(_), None) => Evidence::Missing(
            "the process check after the cancel is pending".into(),
            evidence,
        ),
        (Some(_), Some(_)) => Evidence::Matches(evidence),
    }
}

/// H08: two sessions of K7 that overlap in time, each its own pulse and
/// result (`docs/key-effects.md`, "Who shows what", rule 5): both exit 0;
/// the key shows two green result flashes of two instances, a pulse before
/// the first, no other colour, and its own image at the end.
pub(crate) fn overlap(recs: &[Rec]) -> Evidence {
    let sessions = sessions_titled(recs, OVERLAP.title);
    let shown = timeline(recs, OVERLAP.key);
    let mut evidence: Vec<String> = sessions
        .iter()
        .flat_map(|(s, e)| std::iter::once(*s).chain(*e))
        .map(Rec::line)
        .collect();
    evidence.extend(lines(&shown));
    evidence.extend(frame_note(recs, OVERLAP.key));
    let [(_, first_exit), (second, second_exit), ..] = sessions.as_slice() else {
        return Evidence::Missing(
            format!("K7 started {} session(s); press it twice", sessions.len()),
            evidence,
        );
    };
    let (Some(first_exit), Some(second_exit)) = (first_exit, second_exit) else {
        return Evidence::Missing("a K7 session has not ended".into(), evidence);
    };
    for exit in [first_exit, second_exit] {
        if let Some(problem) = exit_problem(exit, Ending::Code(0)) {
            return Evidence::Contradicts(problem, evidence);
        }
    }
    if second.t_ms >= first_exit.t_ms {
        return Evidence::Missing(
            "the second press came after the first run had ended: nothing overlapped (press K7 again within 3 s)"
                .into(),
            evidence,
        );
    }
    let flashes: BTreeSet<&str> = shown
        .iter()
        .filter_map(|r| match &r.ev {
            Ev::KeyEffect {
                effect, instance, ..
            } if effect == "flash" => Some(instance.as_str()),
            _ => None,
        })
        .collect();
    if let Some(other) = shown.iter().find(|r| {
        matches!(&r.ev, Ev::KeyEffect { effect, color, .. }
            if (effect == "flash" && *color != hex(SUCCESS_GREEN))
                || (effect == "pulse" && *color != hex(RUNNING_YELLOW))
                || effect == "solid")
    }) {
        return Evidence::Contradicts(format!("unexpected effect: {}", other.line()), evidence);
    }
    let Some(first_flash) = shown.iter().position(|r| is_flash(r)) else {
        return Evidence::Missing("no result flash on K7".into(), evidence);
    };
    if !shown[..first_flash]
        .iter()
        .any(|r| is_effect(r, "pulse", RUNNING_YELLOW))
    {
        return Evidence::Contradicts("no yellow pulse before the first result".into(), evidence);
    }
    if flashes.len() < 2 {
        return Evidence::Missing(
            format!(
                "{} result flash(es) on K7, expected one per run",
                flashes.len()
            ),
            evidence,
        );
    }
    if !is_end(shown.last()) {
        return Evidence::Missing("K7's last flash has not ended".into(), evidence);
    }
    // The agent announces no change when the older flash runs out; the
    // simulated device shows whether the newer pulse came back.
    let gap = shown
        .iter()
        .position(|r| matches!(&r.ev, Ev::KeyEffectExpired { .. }))
        .and_then(|expired| {
            let from = shown[expired].t_ms;
            let until = shown[expired + 1..].first()?.t_ms;
            Some(
                recs.iter()
                    .filter(|r| r.t_ms > from && r.t_ms < until)
                    .filter_map(|r| match &r.ev {
                        Ev::Frame { key, delta, .. } if *key == OVERLAP.key => Some(*delta),
                        _ => None,
                    })
                    .sum::<u64>(),
            )
        });
    evidence.push(match gap {
        Some(images) if images > 0 => format!(
            "(mock-device) {images} images on K7 between the older flash running out and the newer result: the newer run's pulse came back (rule 5)"
        ),
        Some(_) => "no image between the two results was observed (on hardware not observable: frames are seen on the simulated device only)".into(),
        None => "the newer result replaced the older flash before it ran out".into(),
    });
    Evidence::Matches(evidence)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stats {
    pub n: usize,
    pub min: u64,
    pub median: u64,
    pub max: u64,
}

pub(crate) fn stats(values: &[u64]) -> Option<Stats> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    Some(Stats {
        n: sorted.len(),
        min: *sorted.first()?,
        median: sorted[sorted.len() / 2],
        max: *sorted.last()?,
    })
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "n={} min={} ms median={} ms max={} ms",
            self.n, self.min, self.median, self.max
        )
    }
}

/// Simulated input to the action it ran (instant log actions only, so the
/// completion is the start): K1's press and release, K6's press.
pub(crate) fn input_latencies(recs: &[Rec]) -> Vec<u64> {
    recs.iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let Ev::SimulatedInput { key, input } = &r.ev else {
                return None;
            };
            let wanted = match (*key, input.as_str()) {
                (1, "press") => PRESS_PRESSED,
                (1, "release") => PRESS_RELEASED,
                (6, "press") => CANCEL_PRESSED,
                _ => return None,
            };
            recs[i + 1..]
                .iter()
                .find(|later| action_name(later) == wanted)
                .map(|later| later.t_ms - r.t_ms)
        })
        .collect()
}

/// A frame polled this soon after its effect was announced may still be
/// the previous effect's (two connections race): not attributed.
const ATTRIBUTION_GRACE_MS: u64 = 60;

/// `(key, instance, effect, frames as (t_ms, images))`.
type EffectFrames = (u16, String, String, Vec<(u64, u64)>);

/// The frames of each effect instance: `(key, instance, effect, frames as
/// (t_ms, images since the previous poll))`, without the first
/// [`ATTRIBUTION_GRACE_MS`] of each.
fn frames_by_effect(recs: &[Rec]) -> Vec<EffectFrames> {
    let mut out: Vec<EffectFrames> = Vec::new();
    // key -> (index into out, since)
    let mut current: BTreeMap<u16, (usize, u64)> = BTreeMap::new();
    for rec in recs {
        match &rec.ev {
            Ev::KeyEffect {
                key,
                instance,
                effect,
                ..
            } => {
                out.push((*key, instance.clone(), effect.clone(), Vec::new()));
                current.insert(*key, (out.len() - 1, rec.t_ms));
            }
            Ev::KeyEffectCleared { key } | Ev::KeyEffectExpired { key, .. } => {
                current.remove(key);
            }
            Ev::Frame { key, delta, .. } => {
                if let Some((index, since)) = current.get(key)
                    && rec.t_ms >= since + ATTRIBUTION_GRACE_MS
                {
                    out[*index].3.push((rec.t_ms, *delta));
                }
            }
            _ => {}
        }
    }
    out
}

/// Intervals between consecutive polled images of one effect, for pulses
/// and flashes. Polling every 20 ms makes each one uncertain by a few tens
/// of milliseconds; a poll that saw several images at once is not counted.
pub(crate) fn frame_intervals(recs: &[Rec]) -> (Vec<u64>, Vec<u64>) {
    let (mut pulse, mut flash) = (Vec::new(), Vec::new());
    for (_, _, effect, frames) in frames_by_effect(recs) {
        let target = match effect.as_str() {
            "pulse" => &mut pulse,
            "flash" => &mut flash,
            _ => continue,
        };
        for pair in frames.windows(2) {
            if pair[1].1 == 1 {
                target.push(pair[1].0 - pair[0].0);
            }
        }
    }
    (pulse, flash)
}

/// The mean interval of each pulse with at least three polled images: its
/// span over the images written in it (not affected by poll jitter).
pub(crate) fn pulse_means(recs: &[Rec]) -> Vec<u64> {
    frames_by_effect(recs)
        .into_iter()
        .filter(|(_, _, effect, frames)| effect == "pulse" && frames.len() >= 3)
        .map(|(_, _, _, frames)| {
            let span = frames[frames.len() - 1].0 - frames[0].0;
            let images: u64 = frames[1..].iter().map(|f| f.1).sum();
            span / images.max(1)
        })
        .collect()
}

/// Images written to the device in all, and the most in one second.
pub(crate) fn write_rate(recs: &[Rec]) -> (u64, u64) {
    let mut per_second: BTreeMap<u64, u64> = BTreeMap::new();
    for rec in recs {
        if let Ev::Frame { delta, .. } = &rec.ev {
            *per_second.entry(rec.t_ms / 1000).or_default() += delta;
        }
    }
    (
        per_second.values().sum(),
        per_second.values().copied().max().unwrap_or(0),
    )
}

/// Images each result flash wrote: `(key, count, images)` from its start
/// to its `endsMs` and 100 ms more (the key's own image once more). The
/// documentation's count: 5 flashes are 10 writes.
pub(crate) fn flash_writes(recs: &[Rec]) -> Vec<(u16, u8, u64)> {
    recs.iter()
        .filter_map(|r| match &r.ev {
            Ev::KeyEffect {
                key,
                effect,
                count: Some(count),
                ends_ms: Some(ends),
                elapsed_ms,
                ..
            } if effect == "flash" => {
                let until = r.t_ms + ends.saturating_sub(*elapsed_ms) + 100;
                let images = recs
                    .iter()
                    .filter(|f| f.t_ms >= r.t_ms && f.t_ms <= until)
                    .filter_map(|f| match &f.ev {
                        Ev::Frame { key: k, delta, .. } if k == key => Some(*delta),
                        _ => None,
                    })
                    .sum();
                Some((*key, *count, images))
            }
            _ => None,
        })
        .collect()
}

/// One agent-side timing over every window of a run: the windows'
/// median 50th percentile, their worst 95th percentile and the maximum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentTiming {
    pub n: u64,
    pub p50_us: u64,
    pub worst_p95_us: u64,
    pub max_us: u64,
}

/// The agent's performance counters over a run ([`Ev::AgentPerf`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AgentSide {
    pub windows: usize,
    pub window_ms: u64,
    pub totals: BTreeMap<String, u64>,
    /// The most of a count in one window, per second.
    pub peaks_per_second: BTreeMap<String, u64>,
    pub timings: BTreeMap<String, AgentTiming>,
}

/// What the agent's counters say about the run; `None` without any.
pub(crate) fn agent_side(recs: &[Rec]) -> Option<AgentSide> {
    let mut side = AgentSide::default();
    let mut p50s: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for rec in recs {
        let Ev::AgentPerf {
            window_ms,
            counts,
            timings,
            ..
        } = &rec.ev
        else {
            continue;
        };
        side.windows += 1;
        side.window_ms = *window_ms;
        for (name, n) in counts {
            *side.totals.entry(name.clone()).or_default() += n;
            let per_second = n * 1000 / (*window_ms).max(1);
            let peak = side.peaks_per_second.entry(name.clone()).or_default();
            *peak = (*peak).max(per_second);
        }
        for (name, timing) in timings {
            let entry = side.timings.entry(name.clone()).or_insert(AgentTiming {
                n: 0,
                p50_us: 0,
                worst_p95_us: 0,
                max_us: 0,
            });
            entry.n += timing.n;
            entry.worst_p95_us = entry.worst_p95_us.max(timing.p95_us);
            entry.max_us = entry.max_us.max(timing.max_us);
            p50s.entry(name.clone()).or_default().push(timing.p50_us);
        }
    }
    if side.windows == 0 {
        return None;
    }
    for (name, mut values) in p50s {
        values.sort_unstable();
        if let Some(timing) = side.timings.get_mut(&name) {
            timing.p50_us = values[values.len() / 2];
        }
    }
    Some(side)
}

/// Microseconds as `µs` below a millisecond, else as `ms` with one decimal.
fn ms(us: u64) -> String {
    if us < 1000 {
        format!("{us} µs")
    } else {
        format!("{}.{} ms", us / 1000, (us % 1000) / 100)
    }
}

/// What each timing of the agent measures, in the order they are shown.
const AGENT_TIMINGS: [(&str, &str); 8] = [
    ("input_queue", "HID read → service task"),
    ("dispatch", "input (or recognised gesture) → dispatch"),
    (
        "gesture",
        "first press → gesture dispatched (includes the gesture windows)",
    ),
    ("action", "dispatch → action done (in place) or handed off"),
    ("detached", "plugin action on its own thread"),
    ("frame_lag", "effect/title frame due → animator awake (lag)"),
    ("image_queue", "encode and queue key images"),
    ("flush", "driver flush: USB writes of the queued images"),
];

/// The evidence lines of the agent's counters.
fn agent_side_lines(side: &AgentSide) -> Vec<String> {
    let mut lines = vec![format!(
        "agent-side counters (DECKPILOT_PERF_STATS, agent-log): {} windows of {} ms",
        side.windows, side.window_ms
    )];
    for (name, what) in AGENT_TIMINGS {
        if let Some(t) = side.timings.get(name) {
            lines.push(format!(
                "agent-side {name} ({what}): n={} median of window p50s={} worst window p95={} max={}",
                t.n,
                ms(t.p50_us),
                ms(t.worst_p95_us),
                ms(t.max_us)
            ));
        }
    }
    let total = |name: &str| side.totals.get(name).copied().unwrap_or(0);
    let peak = |name: &str| side.peaks_per_second.get(name).copied().unwrap_or(0);
    lines.push(format!(
        "agent-side device writes: {} images in {} flushes, at most {} images and {} flushes a second; \
         {} brightness writes; {} inputs read; {} timer frames",
        total("images"),
        total("flushes"),
        peak("images"),
        peak("flushes"),
        total("brightness"),
        total("inputs"),
        total("frames"),
    ));
    lines
}

/// Why the agent's counters break an H11 limit, if they do.
fn agent_side_problem(side: &AgentSide) -> Option<String> {
    let peak = side.peaks_per_second.get("images").copied().unwrap_or(0);
    if peak > MAX_WRITES_PER_SECOND {
        return Some(format!(
            "agent-side: {peak} key images written in one second (> {MAX_WRITES_PER_SECOND})"
        ));
    }
    // A timing without samples is unknown, not zero.
    let p50 = |name: &str| side.timings.get(name).filter(|t| t.n > 0).map(|t| t.p50_us);
    let latency_ms = (p50("dispatch")? + p50("action")?) / 1000;
    (latency_ms > MAX_MEDIAN_LATENCY_MS).then(|| {
        format!(
            "agent-side: dispatch + action {latency_ms} ms (medians of the windows' p50) > \
             {MAX_MEDIAN_LATENCY_MS} ms"
        )
    })
}

/// What the agent's counters lack to judge H11: dispatches and actions
/// (the input path) and key images (the write path).
fn agent_side_gaps(side: &AgentSide) -> Vec<&'static str> {
    let sampled = |name: &str| side.timings.get(name).is_some_and(|t| t.n > 0);
    let mut gaps = Vec::new();
    if !sampled("dispatch") {
        gaps.push("no dispatch");
    }
    if !sampled("action") {
        gaps.push("no action");
    }
    if side.totals.get("images").copied().unwrap_or(0) == 0 || !sampled("flush") {
        gaps.push("no key image write");
    }
    gaps
}

/// What no tool measures, written under every H11.
const NOT_MEASURED: &str = "not measured: when the device showed an image (photons) or when a \
     key was physically pressed; every time above is agent-side (the agent's and this tool's clocks)";

/// H11 on a physical device, which only the agent's counters measure.
fn on_hardware(side: Option<&AgentSide>, evidence: Vec<String>) -> Evidence {
    match side {
        Some(side) => match agent_side_gaps(side).as_slice() {
            [] => Evidence::Matches(evidence),
            gaps => Evidence::Missing(
                format!(
                    "the agent's counters saw {}: nothing to judge them by",
                    gaps.join(", ")
                ),
                evidence,
            ),
        },
        None => Evidence::Missing(
            "no agent-side counters (an agent without DECKPILOT_PERF_STATS support?): a \
             physical device reports neither input times, frames nor USB writes; only \
             CPU/RSS were measured"
                .into(),
            evidence,
        ),
    }
}

/// H11 from every event of the session and the CPU/RSS samples.
pub(crate) fn performance(recs: &[Rec], samples: &[(u64, f64, u64)], mock: bool) -> Evidence {
    let mut evidence = Vec::new();
    let latency = stats(&input_latencies(recs));
    let (pulse, flash) = frame_intervals(recs);
    let (pulse, flash) = (stats(&pulse), stats(&flash));
    let means = stats(&pulse_means(recs));
    let (writes, peak) = write_rate(recs);
    let fmt = |s: Option<Stats>| s.map_or_else(|| "not observed".to_owned(), |s| s.to_string());
    evidence.push(format!(
        "input → action (simulated input to its probe action, tool+ipc): {}",
        fmt(latency)
    ));
    evidence.push(format!(
        "pulse frame intervals, polled ±20 ms (mock-device): {}",
        fmt(pulse)
    ));
    evidence.push(format!(
        "pulse mean interval per pulse, span/images (mock-device): {}",
        fmt(means)
    ));
    evidence.push(format!(
        "flash frame intervals, polled ±20 ms (mock-device): {}",
        fmt(flash)
    ));
    evidence.push(if writes > 0 {
        format!("device writes (mock-device): {writes} images, at most {peak} in one second")
    } else {
        "device writes: not observed".into()
    });
    for (key, count, images) in flash_writes(recs) {
        if images > 0 {
            evidence.push(format!(
                "K{key} flash ×{count}: {images} images (mock-device; documented: {} writes, then the key's own image)",
                2 * u64::from(count)
            ));
        }
    }
    let side = agent_side(recs);
    if let Some(side) = &side {
        evidence.extend(agent_side_lines(side));
    } else {
        evidence.push("agent-side counters: none (the agent did not log any)".into());
    }
    if samples.is_empty() {
        evidence.push(NOT_MEASURED.into());
        return Evidence::Missing("no CPU/RSS sample of the agent".into(), evidence);
    }
    #[expect(clippy::cast_precision_loss, reason = "a few hundred samples")]
    let mean = samples.iter().map(|s| s.1).sum::<f64>() / samples.len() as f64;
    let max_cpu = samples.iter().map(|s| s.1).fold(0.0, f64::max);
    let max_rss = samples.iter().map(|s| s.2).max().unwrap_or(0);
    evidence.push(format!(
        "agent CPU (ps, metrics.tsv): {} samples, mean {mean:.1} %, max {max_cpu:.1} %; RSS max {} MiB",
        samples.len(),
        max_rss / 1024
    ));
    evidence.push(NOT_MEASURED.into());
    if let Some(problem) = side.as_ref().and_then(agent_side_problem) {
        return Evidence::Contradicts(problem, evidence);
    }
    if !mock {
        return on_hardware(side.as_ref(), evidence);
    }
    let (Some(latency), Some(means)) = (latency, means) else {
        return Evidence::Missing("no input latency or pulse frames observed".into(), evidence);
    };
    if latency.median > MAX_MEDIAN_LATENCY_MS {
        return Evidence::Contradicts(
            format!(
                "median input latency {} ms > {MAX_MEDIAN_LATENCY_MS} ms",
                latency.median
            ),
            evidence,
        );
    }
    if means.min < MIN_PULSE_INTERVAL_MS {
        return Evidence::Contradicts(
            format!(
                "a pulse wrote an image every {} ms on average (< {MIN_PULSE_INTERVAL_MS} ms)",
                means.min
            ),
            evidence,
        );
    }
    if peak > MAX_WRITES_PER_SECOND {
        return Evidence::Contradicts(
            format!("{peak} device writes in one second (> {MAX_WRITES_PER_SECOND})"),
            evidence,
        );
    }
    Evidence::Matches(evidence)
}

// ---------------------------------------------------------------------
// The profile
// ---------------------------------------------------------------------

/// The test profile: K1–K7 as in the module documentation. Terminal
/// sessions run in `workdir` (the test data directory), not in the home
/// directory.
#[allow(clippy::too_many_lines)] // One binding after the other.
fn effects_profile(catalog: &ModelCatalog, workdir: &Path) -> Result<Profile, String> {
    let registry = deckpilot_modules::builtin(Os::current()).action_registry();
    let mut profile = Profile::new("Hardware effects");
    let model = catalog
        .get(&DeviceModelId::new(MK2))
        .ok_or("the MK.2 model is missing from the catalog")?;
    let mut layout = DeviceLayout::new("Hardware effects", model.id.clone());
    let home = layout.home_page;
    let page = layout
        .pages
        .iter_mut()
        .find(|page| page.id == home)
        .ok_or("layout without a home page")?;
    let mut bind = |profile: &mut Profile,
                    number: u16,
                    label: &str,
                    trigger: Trigger,
                    name: &str,
                    action: Option<(deckpilot_core::ActionTypeId, ActionParameters)>|
     -> Result<(), String> {
        // `None`: the probe that reports the input and changes nothing.
        let action = match action {
            Some((type_id, parameters)) => registry
                .create_instance(name, type_id, &parameters)
                .map_err(|e| format!("{name}: {e}"))?,
            None => qa::probe_action(&registry, name)?,
        };
        page.bindings.push(ControlBinding {
            control: key(number),
            trigger,
            target: BindingTarget::action(action.id),
            label: Some(label.to_owned()),
            appearance: None,
        });
        profile.actions.push(action);
        Ok(())
    };
    for (trigger, name) in [
        (Trigger::Press, PRESS_PRESSED),
        (Trigger::Release, PRESS_RELEASED),
    ] {
        bind(&mut profile, 1, "PRESS", trigger, name, None)?;
    }
    for (trigger, gesture) in [
        (Trigger::Click, GestureKind::Single),
        (Trigger::DoubleClick, GestureKind::Double),
        (Trigger::LongPress, GestureKind::Long),
    ] {
        let name = gesture.action();
        bind(&mut profile, 2, "GESTURE", trigger, name, None)?;
    }
    for terminal_key in TERMINAL_KEYS {
        // As the journeys test wires it (`apps/agent/tests/key_effect_actions.rs`,
        // `run_in_terminal` with feedback): Program and literal Arguments,
        // `keyFeedback` = the built-in Terminal status profile.
        let parameters = ActionParameters::new()
            .with("program", ParameterValue::Text(SHELL.into()))
            .with(
                "arguments",
                ParameterValue::Text(terminal_key.args.join("\n")),
            )
            .with("title", ParameterValue::Text(terminal_key.title.into()))
            .with(
                "workingDirectory",
                ParameterValue::Text(workdir.to_string_lossy().into_owned()),
            )
            .with(
                terminal::KEY_FEEDBACK,
                ParameterValue::Text(deckpilot_core::key_effects::TERMINAL_STATUS.into()),
            );
        bind(
            &mut profile,
            terminal_key.key,
            terminal_key.label,
            Trigger::Press,
            &terminal_key.action(),
            Some((terminal::run_id(), parameters)),
        )?;
    }
    bind(
        &mut profile,
        6,
        "CANCEL",
        Trigger::Press,
        CANCEL_PRESSED,
        None,
    )?;
    page.gestures.push(KeyGestureSettings {
        control: key(2),
        double_click_ms: Some(DEFAULT_DOUBLE_CLICK_MS),
        long_press_ms: Some(DEFAULT_LONG_PRESS_MS),
    });
    let layout_id = layout.id;
    profile.layouts.push(layout);
    profile
        .activate_layout(layout_id)
        .map_err(|e| e.to_string())?;
    let issues = profile.validate(catalog);
    if !issues.is_empty() {
        return Err(format!("test profile is invalid: {issues:?}"));
    }
    Ok(profile)
}

/// Keys may start sessions of `/bin/sh` (and the file it resolves to).
fn terminal_settings() -> ModuleSettings {
    let mut programs = vec![SHELL.to_owned()];
    if let Ok(resolved) = std::fs::canonicalize(SHELL) {
        let resolved = resolved.to_string_lossy().into_owned();
        if resolved != SHELL {
            programs.push(resolved);
        }
    }
    ModuleSettings {
        enabled: true,
        config: ActionParameters::new()
            .with(terminal::ALLOW_SESSIONS, ParameterValue::Boolean(true))
            .with(
                terminal::ALLOWED_EXECUTABLES,
                ParameterValue::Text(programs.join("\n")),
            ),
    }
}

/// A new, password-protected configuration with the test profile.
fn prepare(root: &Path, dir: &Path) -> Result<(DatabaseKey, Profile), String> {
    qa::prepare_dir(root, dir)?;
    let key = Vault::new(dir.join("deckpilot.db"))
        .initialize(&Password::new(PASSWORD))
        .map_err(|e| e.to_string())?;
    let store = SqliteStore::open(dir.join("deckpilot.db"), &Encryption::Key(key.clone()))
        .map_err(|e| e.to_string())?;
    let workdir = dir.canonicalize().map_err(|e| e.to_string())?;
    let profile = effects_profile(&ModelCatalog::builtin(), &workdir)?;
    store.save_profile(&profile).map_err(|e| e.to_string())?;
    store
        .set_active_profile(Some(profile.id))
        .map_err(|e| e.to_string())?;
    store
        .set_module_state(&terminal::module_id(), &terminal_settings())
        .map_err(|e| e.to_string())?;
    Ok((key, profile))
}

// ---------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------

struct StepResult {
    id: &'static str,
    title: &'static str,
    answer: Option<Answer>,
    /// The tool gave `answer` (`--mock`), not the owner.
    auto: bool,
    verdict: Verdict,
    reason: String,
    evidence: Vec<String>,
}

struct Session<'a> {
    agent: &'a Agent,
    rec: Arc<Recorder>,
    device: DeviceId,
    layout: LayoutId,
    page: PageId,
    mock: bool,
    /// Prompts read stdin (always on hardware; `--mock --interactive`).
    interactive: bool,
    simulator: Option<Simulator>,
    base: BTreeMap<u16, Option<String>>,
    results: Vec<StepResult>,
}

impl Session<'_> {
    fn begin(&self, id: &str, title: &str, instruction: &str, expected: &str) -> u64 {
        println!("\n== {id} {title} ==");
        println!("  Do:       {instruction}");
        println!("  Expected: {expected}");
        self.rec.push(
            Source::Tool,
            Ev::Step {
                step: id.into(),
                phase: "start".into(),
            },
        );
        self.rec.now()
    }

    /// Waits for Enter after a press; `false` when the owner typed `skip`.
    fn enter(&self, id: &str, prompt: &str) -> bool {
        if !self.interactive {
            return true;
        }
        loop {
            let Some(line) = qa::prompt(&format!("  {prompt} — then press Enter (or type skip) "))
            else {
                return false;
            };
            match parse_answer(&line) {
                Some(Answer::Continue) => return true,
                Some(Answer::Skip) => {
                    self.answered(id, Answer::Skip);
                    return false;
                }
                _ => println!("  (a bare Enter continues, `skip` skips the step)"),
            }
        }
    }

    /// Asks a visual question: y, n or skip; `--mock` answers y.
    fn ask(&self, id: &str, question: &str) -> Answer {
        let answer = if self.interactive {
            loop {
                let Some(line) = qa::prompt(&format!("  {question} [y/n/skip] ")) else {
                    break Answer::Skip;
                };
                match parse_answer(&line) {
                    Some(answer @ (Answer::Yes | Answer::No | Answer::Skip)) => break answer,
                    _ => println!("  (answer y, n or skip)"),
                }
            }
        } else {
            println!("  {question} [y/n/skip] y (simulated)");
            Answer::Yes
        };
        self.answered(id, answer);
        answer
    }

    fn answered(&self, id: &str, answer: Answer) {
        self.rec.push(
            Source::Tool,
            Ev::Answer {
                step: id.into(),
                answer: format!("{answer:?}").to_lowercase(),
            },
        );
    }

    /// Evaluates the events since `from` until they settle or `timeout`.
    fn settle(&self, from: u64, timeout: Duration, check: impl Fn(&[Rec]) -> Evidence) -> Evidence {
        let deadline = Instant::now() + timeout;
        loop {
            let evidence = check(&self.rec.since(from));
            if evidence.settled() || Instant::now() >= deadline {
                return evidence;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn record(
        &mut self,
        id: &'static str,
        title: &'static str,
        answer: Option<Answer>,
        evidence: &Evidence,
    ) {
        let auto = answer.is_some() && !self.interactive;
        let (verdict, reason) = verdict(answer, evidence, auto);
        println!("  [{}] {id}: {reason}", verdict.name());
        for line in evidence.lines() {
            println!("      {line}");
        }
        self.rec.push(
            Source::Tool,
            Ev::Step {
                step: id.into(),
                phase: verdict.name().to_lowercase(),
            },
        );
        self.results.push(StepResult {
            id,
            title,
            answer,
            auto,
            verdict,
            reason,
            evidence: evidence.lines().to_vec(),
        });
    }

    fn skipped(&mut self, id: &'static str, title: &'static str) {
        self.record(
            id,
            title,
            Some(Answer::Skip),
            &Evidence::Missing("skipped".into(), Vec::new()),
        );
    }

    fn sim(&mut self) -> Option<(&mut Simulator, &Recorder)> {
        let rec = &*self.rec;
        self.simulator.as_mut().map(|s| (s, rec))
    }

    fn h02_press(&mut self) {
        let (id, title) = ("H02", "K1 PRESS: press and release");
        let from = self.begin(
            id,
            title,
            "Press K1 (PRESS) once and release it.",
            "The keys show PRESS, GESTURE, OK, FAIL, LONG (top row), CANCEL, OVERLAP (second row, left); \
             the agent runs `K1 PRESS pressed` on the press and `K1 PRESS released` on the release.",
        );
        if !self.enter(id, "Press and release K1") {
            return self.skipped(id, title);
        }
        if let Some((sim, rec)) = self.sim() {
            sim.hold(rec, 1, Duration::from_millis(150));
        }
        let evidence = self.settle(from, Duration::from_secs(5), press_release);
        let answer = self.ask(
            id,
            "Did the keys show PRESS … OVERLAP as described (upright, not mirrored)?",
        );
        self.record(id, title, Some(answer), &evidence);
    }

    fn h03_gestures(&mut self) {
        let (id, title) = ("H03", "K2 GESTURE: single, double and long press");
        self.begin(
            id,
            title,
            &format!(
                "On K2 (GESTURE): a single press, then a double press (two presses within \
                 {DEFAULT_DOUBLE_CLICK_MS} ms), then a long press (hold at least {DEFAULT_LONG_PRESS_MS} ms), \
                 each when asked."
            ),
            "Each gesture runs only its own action (`K2 GESTURE single`, `… double`, `… long`); \
             the agent's log shows Click, DoubleClick, LongPress.",
        );
        let mut all = Vec::new();
        let mut worst: Option<Evidence> = None;
        for (kind, prompt) in [
            (GestureKind::Single, "Press K2 once (single press)"),
            (GestureKind::Double, "Double-press K2"),
            (
                GestureKind::Long,
                "Hold K2 for about one second, then release",
            ),
        ] {
            let from = self.rec.now();
            if !self.enter(id, prompt) {
                return self.skipped(id, title);
            }
            if let Some((sim, rec)) = self.sim() {
                match kind {
                    GestureKind::Single => sim.tap(rec, 2),
                    GestureKind::Double => {
                        sim.tap(rec, 2);
                        std::thread::sleep(Duration::from_millis(60));
                        sim.tap(rec, 2);
                    }
                    GestureKind::Long => sim.hold(rec, 2, Duration::from_millis(1000)),
                }
            }
            // A click is only known once the double-click window passed.
            let evidence = self.settle(from, Duration::from_secs(4), |recs| gesture(recs, kind));
            // Let a late second gesture show before the next one starts.
            std::thread::sleep(Duration::from_millis(
                u64::from(DEFAULT_DOUBLE_CLICK_MS) + 200,
            ));
            let evidence = match evidence {
                Evidence::Matches(_) => gesture(&self.rec.since(from), kind),
                other => other,
            };
            all.push(format!("-- {} --", kind.engine()));
            all.extend(evidence.lines().iter().cloned());
            worst = Some(match (worst, evidence) {
                (Some(c @ Evidence::Contradicts(..)), _) | (_, c @ Evidence::Contradicts(..)) => c,
                (Some(m @ Evidence::Missing(..)), _) | (_, m @ Evidence::Missing(..)) => m,
                (_, matches) => matches,
            });
        }
        let evidence = match worst {
            Some(Evidence::Contradicts(why, _)) => Evidence::Contradicts(why, all),
            Some(Evidence::Missing(why, _)) => Evidence::Missing(why, all),
            _ => Evidence::Matches(all),
        };
        self.record(id, title, None, &evidence);
    }

    fn terminal_step(
        &mut self,
        id: &'static str,
        title: &'static str,
        terminal: TerminalKey,
        code: i64,
        colour: (&str, Rgb),
    ) {
        let from = self.begin(
            id,
            title,
            &format!(
                "Press K{} ({}) once. It runs `/bin/sh -c '{}'`.",
                terminal.key,
                terminal.label,
                terminal.script()
            ),
            &format!(
                "K{k} pulses yellow for about 3 s, then flashes {name} 5 times, then shows {label} again; \
                 the session exits with code {code}.",
                k = terminal.key,
                name = colour.0,
                label = terminal.label
            ),
        );
        if !self.enter(
            id,
            &format!(
                "Press K{} and watch it until it shows {} again",
                terminal.key, terminal.label
            ),
        ) {
            return self.skipped(id, title);
        }
        if let Some((sim, rec)) = self.sim() {
            sim.tap(rec, terminal.key);
        }
        let evidence = self.settle(from, Duration::from_secs(15), |recs| {
            terminal_journey(recs, terminal, Ending::Code(code), colour.1, 5)
        });
        let answer = self.ask(
            id,
            &format!(
                "Did K{} pulse yellow while running, flash {} 5 times, then show {} again?",
                terminal.key, colour.0, terminal.label
            ),
        );
        self.record(id, title, Some(answer), &evidence);
    }

    fn h07_cancel(&mut self) {
        let (id, title) = ("H07", "K5 LONG cancelled with K6 CANCEL");
        let from = self.begin(
            id,
            title,
            "Press K5 (LONG): it runs `/bin/sh -c 'sleep 60'`. While it pulses (after about 5 s), \
             press K6 (CANCEL). This tool then stops K5's session as Terminals › Stop does \
             (`terminateTerminal`).",
            "K5 pulses yellow until K6 is pressed, then flashes grey twice and shows LONG again; \
             the session ends as stopped and its `sleep 60` process is gone.",
        );
        if !self.enter(
            id,
            "Press K5, wait about 5 s, press K6, wait until K5 shows LONG",
        ) {
            return self.skipped(id, title);
        }
        if let Some((sim, rec)) = self.sim() {
            sim.tap(rec, LONG.key);
            let started = |recs: &[Rec]| {
                let running = !sessions_titled(recs, LONG.title).is_empty()
                    && timeline(recs, LONG.key)
                        .iter()
                        .any(|r| is_effect(r, "pulse", RUNNING_YELLOW));
                if running {
                    Evidence::Matches(Vec::new())
                } else {
                    Evidence::Missing(String::new(), Vec::new())
                }
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            while !started(&rec.since(from)).settled() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::sleep(Duration::from_millis(1500));
            if let Some((sim, rec)) = self.sim() {
                sim.tap(rec, 6);
            }
        }
        let evidence = self.settle(from, Duration::from_secs(15), cancelled);
        let answer = self.ask(
            id,
            "Did K5 pulse yellow, then after K6 flash grey twice, then show LONG again?",
        );
        self.record(id, title, Some(answer), &evidence);
    }

    fn h08_overlap(&mut self) {
        let (id, title) = ("H08", "K7 OVERLAP: two runs of one key");
        let from = self.begin(
            id,
            title,
            "Press K7 (OVERLAP), then press K7 again about 2 s later, while it still pulses. \
             Each press runs `/bin/sh -c 'sleep 3; exit 0'` in a session of its own.",
            "K7 pulses; when the first run ends (≈3 s) it flashes green 5 times over the second run's pulse, \
             the pulse comes back, then the second run's 5 green flashes, then OVERLAP again. \
             Each session owns its effects; a result never clears the other run's \
             (docs/key-effects.md, \"Who shows what\", rule 5).",
        );
        if !self.enter(
            id,
            "Press K7, again 2 s later, then wait until it shows OVERLAP (≈7 s)",
        ) {
            return self.skipped(id, title);
        }
        if let Some((sim, rec)) = self.sim() {
            sim.tap(rec, OVERLAP.key);
            std::thread::sleep(Duration::from_secs(2));
            if let Some((sim, rec)) = self.sim() {
                sim.tap(rec, OVERLAP.key);
            }
        }
        let evidence = self.settle(from, Duration::from_secs(20), overlap);
        let answer = self.ask(
            id,
            "Did K7 pulse, flash green, pulse again, flash green again, then show OVERLAP?",
        );
        self.record(id, title, Some(answer), &evidence);
    }

    fn h12_restored(&mut self) {
        let (id, title) = ("H12", "Everything restored");
        let from = self.begin(
            id,
            title,
            "Look at the whole device without pressing anything.",
            "Every key shows its own label without a border; no effect is left and no session runs.",
        );
        let check = |_: &[Rec]| {
            let effects =
                match fresh_effects(&self.agent.paths, &self.device, self.layout, self.page) {
                    Ok(effects) => effects,
                    Err(error) => {
                        return Evidence::Missing(format!("watchKeyEffects: {error}"), Vec::new());
                    }
                };
            let running = self.rec.running.lock().expect("running").clone();
            let mut evidence = vec![
                format!(
                    "(ipc, a new watchKeyEffects) effects on the page now: {:?}",
                    effects
                        .iter()
                        .map(|e| format!("{} {}", e.control, e.instance))
                        .collect::<Vec<_>>()
                ),
                format!("(ipc terminalsChanged) sessions running: {running:?}"),
            ];
            let mut changed = Vec::new();
            if self.mock {
                let now = mock_hashes(self.agent, &self.device);
                changed = (1..=7)
                    .filter(|k| now.get(k) != self.base.get(k))
                    .collect::<Vec<u16>>();
                evidence.push(format!(
                    "(mock-device) keys whose image differs from the start: {changed:?}"
                ));
            }
            if !running.is_empty() {
                Evidence::Contradicts("a terminal session still runs".into(), evidence)
            } else if !effects.is_empty() {
                Evidence::Missing("an effect is still shown".into(), evidence)
            } else if !changed.is_empty() {
                Evidence::Contradicts("a key does not show its own image again".into(), evidence)
            } else {
                Evidence::Matches(evidence)
            }
        };
        let evidence = self.settle(from, Duration::from_secs(5), check);
        let answer = self.ask(
            id,
            "Do all keys show their own labels (PRESS … OVERLAP) with no coloured border?",
        );
        self.record(id, title, Some(answer), &evidence);
    }

    fn h11(&mut self) {
        let (id, title) = (
            "H11",
            "Latency, frames, writes, CPU and memory (agent-side)",
        );
        self.begin(
            id,
            title,
            "Nothing to press: the tool evaluates the whole session.",
            "Input handled quickly, pulse frames at most every 100 ms, at most 60 writes a second, \
             modest CPU. Agent-side only: the frames and the latency of the simulated device \
             with --mock, the agent's own counters on hardware; nothing measures the display.",
        );
        // The agent's last window of counters is logged up to a second
        // after it ends.
        std::thread::sleep(Duration::from_millis(1300));
        let samples = self.rec.metrics.lock().expect("metrics").clone();
        let evidence = performance(&self.rec.since(0), &samples, self.mock);
        self.record(id, title, None, &evidence);
        let _ = self.enter(id, "Review the numbers above");
    }
}

// ---------------------------------------------------------------------
// The report
// ---------------------------------------------------------------------

const EVIDENCE_SOURCES: &str = "\
- `ipc` (events.jsonl): the agent's event stream on a desktop connection — `state` (devices, \
  serials hashed), `actionCompleted` (key presses and gestures, by their probe action), \
  `executionStarted/Progress/Finished`, `terminalsChanged` (session start; exit with code, signal \
  and whether it was stopped), and `watchKeyEffects` on the test page (which effect each key \
  shows, as it starts, is replaced and ends). Effect *frames* are not IPC events.
- `agent-log` (agent-output.log, agent started with `--log-level debug`): `gesture` lines \
  (deckpilot_agent::service::gestures: the gesture recognised on a key), `terminal session \
  started/ended/stopped by the user` (deckpilot_agent::terminal), `key feedback of a terminal \
  session` (deckpilot_agent::effects), warnings and errors. The agent takes `--log-level`, not \
  `RUST_LOG`. `agentPerf`: the agent's counters (`DECKPILOT_PERF_STATS=1`, \
  `deckpilot_agent::perf`), one window a second of agent-side counts and timings: HID reads to \
  the service task, dispatch, actions, gestures, frame lag, image encoding, flushes (the USB \
  writes) and writes a second. Agent-side only: when the device showed an image is not \
  measured.
- `mock-device` (`--mock` only): every image the simulated MK.2's keys got (`inspectMockDevice`, \
  polled every 20 ms): effect frames, their intervals and the write rate.
- `tool`: step markers, answers, simulated input (`--mock`), K6's `terminateTerminal` of K5's \
  session and the `ps` checks of its `sleep 60` process; `metrics.tsv`: `ps -o %cpu,rss` of the \
  agent once a second.";

fn write_report(path: &Path, header: &str, results: &[StepResult]) -> std::io::Result<()> {
    let mut text = format!(
        "# Stream Deck key effects hardware test\n\n{header}\n\n## Keys\n\n\
         | Key | Label | Binding |\n| --- | ----- | ------- |\n\
         | K1 | PRESS | Reports `{PRESS_PRESSED}` on press, `{PRESS_RELEASED}` on release |\n\
         | K2 | GESTURE | Reports a click, double click ({DEFAULT_DOUBLE_CLICK_MS} ms) and long press ({DEFAULT_LONG_PRESS_MS} ms) |\n"
    );
    for terminal_key in TERMINAL_KEYS {
        if terminal_key.key == OVERLAP.key {
            text.push_str(
                "| K6 | CANCEL | Reports the press; the tool then stops K5's running session (`terminateTerminal`) |\n",
            );
        }
        let _ = writeln!(
            text,
            "| K{} | {} | Run in terminal `{SHELL} -c '{}'`, key feedback Terminal status{} |",
            terminal_key.key,
            terminal_key.label,
            terminal_key.script(),
            if terminal_key.key == OVERLAP.key {
                ", pressed twice"
            } else {
                ""
            }
        );
    }
    text.push_str(
        "\n\"Reports\": Clear Key Effect with its defaults, a key action that changes nothing; \
         its `actionCompleted` event names the input. Terminal sessions run in the test data \
         directory.\n\n## Results\n\n| Step | Result | Owner | Why |\n| ---- | ------ | ----- | --- |\n",
    );
    for result in results {
        let _ = writeln!(
            text,
            "| {} {} | {} | {} | {} |",
            result.id,
            result.title,
            if result.verdict == Verdict::Pass {
                result.verdict.name().to_owned()
            } else {
                format!("**{}**", result.verdict.name())
            },
            match (result.answer, result.auto) {
                (None, _) => "—".to_owned(),
                (Some(a), false) => format!("{a:?}").to_lowercase(),
                (Some(a), true) => format!("{a:?} (auto, simulated)").to_lowercase(),
            },
            result.reason.replace('|', "\\|")
        );
    }
    text.push_str("\n## Evidence\n");
    for result in results {
        let _ = write!(
            text,
            "\n### {} {}\n\n{}: {}\n\n```\n{}\n```\n",
            result.id,
            result.title,
            result.verdict.name(),
            result.reason,
            result.evidence.join("\n")
        );
    }
    let _ = write!(text, "\n## Evidence sources\n\n{EVIDENCE_SOURCES}\n");
    std::fs::write(path, text)
}

// ---------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------

struct Options {
    dir: PathBuf,
    mock: bool,
    /// Prompts read stdin (always on hardware; `--mock --interactive`).
    interactive: bool,
    /// `--steps`: only these.
    steps: Vec<String>,
    launch: Launch,
}

#[allow(clippy::too_many_lines)] // The session from start to stop.
fn run(
    root: &Path,
    options: &Options,
    run: &Run,
    results: &mut Vec<StepResult>,
    device_line: &mut String,
) -> Result<(), String> {
    let (dir, mock, interactive, steps) = (
        options.dir.as_path(),
        options.mock,
        options.interactive,
        &options.steps,
    );
    let (key, profile) = prepare(root, dir)?;
    let agent = Agent::start(&options.launch, dir)?;
    agent.unlock(&key)?;
    let status = agent.wait_for_device(Duration::from_secs(30));
    let status = match status {
        Ok(status) => status,
        Err(error) => {
            agent.stop();
            return Err(error);
        }
    };
    let device = qa::first_device(&status).ok_or("device vanished")?.clone();
    *device_line = format!(
        "Device: {} ({}, via {})",
        device.model_name,
        hash_serial(&device.id.serial),
        device.source
    );
    if device.id.model.as_str() != MK2 {
        agent.stop();
        return Err(format!(
            "detected {} (the test layout is for the MK.2)",
            device.id.model
        ));
    }
    if let Err(error) = agent.wait(Duration::from_secs(10), "the test layout", |s| {
        qa::shows_layout(s, &profile)
    }) {
        agent.stop();
        return Err(error);
    }

    let rec = Arc::new(Recorder::new(&dir.join("events.jsonl"), run)?);
    Tracker::default().status(&rec, &status);
    let layout = &profile.layouts[0];
    let ipc = {
        let rec = rec.clone();
        let context = IpcContext {
            paths: agent.paths.clone(),
            agent_pid: agent.pid(),
            device: device.id.clone(),
            layout: layout.id,
            page: layout.home_page,
        };
        std::thread::spawn(move || {
            let result = qa::runtime().block_on(ipc_loop(rec.clone(), context));
            if let Err(message) = result {
                rec.push(Source::Ipc, Ev::Error { message });
            }
        })
    };
    let mut threads = vec![
        spawn_log_tail(rec.clone(), dir.join("agent-output.log"), run.clone()),
        spawn_metrics(rec.clone(), agent.pid(), dir.join("metrics.tsv")),
    ];
    if mock {
        threads.push(spawn_frames(
            rec.clone(),
            agent.paths.clone(),
            device.id.clone(),
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rec
        .since(0)
        .iter()
        .any(|r| matches!(&r.ev, Ev::Event { name } if name == "watching"))
    {
        if Instant::now() > deadline {
            rec.stop.store(true, Ordering::SeqCst);
            agent.stop();
            return Err("the agent's event stream did not start".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The keys' images once the layout is drawn (`--mock`).
    std::thread::sleep(Duration::from_millis(500));
    let base = if mock {
        mock_hashes(&agent, &device.id)
    } else {
        BTreeMap::new()
    };
    let simulator = if mock {
        Some(Simulator::connect(&agent.paths, device.id.clone())?)
    } else {
        None
    };
    let mut session = Session {
        agent: &agent,
        rec: rec.clone(),
        device: device.id.clone(),
        layout: layout.id,
        page: layout.home_page,
        mock,
        interactive,
        simulator,
        base,
        results: Vec::new(),
    };
    // `--steps H03,H05`: only these, in the order of STEPS.
    let wanted = |id: &str| steps.is_empty() || steps.iter().any(|s| s.eq_ignore_ascii_case(id));
    for id in STEPS {
        if !wanted(id) {
            continue;
        }
        match id {
            "H02" => session.h02_press(),
            "H03" => session.h03_gestures(),
            "H05" => session.terminal_step("H05", "K3 OK: exit 0", OK, 0, ("green", SUCCESS_GREEN)),
            "H06" => {
                session.terminal_step("H06", "K4 FAIL: exit 42", FAIL, 42, ("red", FAILURE_RED));
            }
            "H07" => session.h07_cancel(),
            "H08" => session.h08_overlap(),
            "H12" => session.h12_restored(),
            _ => session.h11(),
        }
    }
    *results = std::mem::take(&mut session.results);
    drop(session);

    rec.stop.store(true, Ordering::SeqCst);
    let _ = ipc.join();
    for thread in threads {
        let _ = thread.join();
    }
    agent.stop();
    Ok(())
}

pub fn command(root: &Path, args: &[String]) -> Result<(), String> {
    let flag = |name: &str| args.iter().any(|a| a == name);
    let mock = flag("--mock");
    let run_info = Run::new();
    let options = Options {
        dir: qa::option(args, "--dir")
            .map_or_else(|| root.join(".dev/hardware-effects"), PathBuf::from),
        mock,
        // `--mock --interactive`: presses are still simulated, but every
        // prompt waits for stdin, to rehearse the session.
        interactive: !mock || flag("--interactive"),
        steps: qa::option(args, "--steps")
            .map(|list| {
                list.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        launch: Launch {
            binary: qa::agent_binary(root, qa::option(args, "--agent"))?,
            mock,
            args: vec!["--log-level".into(), "debug".into()],
            // The agent's own counters (`apps/agent/src/perf.rs`), one
            // line a second, tagged with this run.
            env: vec![
                (PERF_STATS_ENV.into(), "1".into()),
                (PERF_RUN_ENV.into(), run_info.id.clone()),
            ],
        },
    };
    if let Some(unknown) = options
        .steps
        .iter()
        .find(|s| !STEPS.iter().any(|id| id.eq_ignore_ascii_case(s)))
    {
        return Err(format!(
            "unknown step {unknown}; the steps are {}",
            STEPS.join(", ")
        ));
    }
    qa::check_device_owner(mock, flag("--force"))?;
    println!("run {} (report format {})", run_info.id, qa::REPORT_FORMAT);
    let cleanup = qa::Cleanup::install(&options.dir);
    let mut results = Vec::new();
    let mut device_line = String::new();
    let outcome = run(root, &options, &run_info, &mut results, &mut device_line);
    drop(cleanup);
    let mut flags = Vec::new();
    if mock {
        flags.push("`--mock`".to_owned());
    }
    if mock && options.interactive {
        flags.push("`--interactive`".to_owned());
    }
    if !options.steps.is_empty() {
        flags.push(format!("`--steps {}`", options.steps.join(",")));
    }
    let header = format!(
        "{}\n\n{}\n\nEvents: `events.jsonl` (`t_ms`: milliseconds since the tool started, \
         monotonic; the first line is the run), `metrics.tsv`, the agent's output \
         `agent-output.log` (redacted when the tool ended).",
        run_info.header("hardware-effects", root, &flags.join(" "), mock),
        if device_line.is_empty() {
            "Device: none".to_owned()
        } else {
            device_line
        }
    );
    let path = options.dir.join("report.md");
    if options.dir.join(qa::MARKER).is_file() {
        let _ = write_report(&path, &header, &results);
        println!("\nreport: {}", path.display());
    }
    outcome?;
    let count = |v: Verdict| results.iter().filter(|r| r.verdict == v).count();
    println!(
        "{} passed, {} failed, {} inconclusive",
        count(Verdict::Pass),
        count(Verdict::Fail),
        count(Verdict::Inconclusive)
    );
    if count(Verdict::Fail) > 0 {
        Err("hardware effects test failed".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(t_ms: u64, ev: Ev) -> Rec {
        Rec {
            t_ms,
            source: Source::Ipc,
            ev,
        }
    }

    fn action(t: u64, name: &str) -> Rec {
        rec(
            t,
            Ev::Action {
                name: name.into(),
                status: "succeeded".into(),
            },
        )
    }

    fn started(t: u64, session: u64, terminal: TerminalKey) -> Rec {
        rec(
            t,
            Ev::TerminalStarted {
                session,
                title: terminal.title.into(),
                program: SHELL.into(),
                args: terminal.args.join(" "),
            },
        )
    }

    fn exited(t: u64, session: u64, code: Option<i64>, terminated: bool) -> Rec {
        rec(
            t,
            Ev::TerminalExited {
                session,
                title: String::new(),
                code,
                signal: None,
                terminated,
                duration_ms: 0,
            },
        )
    }

    fn effect(t: u64, key: u16, instance: &str, kind: &str, colour: Rgb, count: Option<u8>) -> Rec {
        rec(
            t,
            Ev::KeyEffect {
                key,
                instance: instance.into(),
                layer: if kind == "pulse" {
                    "activity"
                } else {
                    "completion"
                }
                .into(),
                effect: kind.into(),
                color: hex(colour),
                count,
                on_ms: None,
                off_ms: None,
                cycle_ms: None,
                ends_ms: (kind == "flash").then_some(1200),
                elapsed_ms: 0,
            },
        )
    }

    fn cleared(t: u64, key: u16) -> Rec {
        rec(t, Ev::KeyEffectCleared { key })
    }

    fn expired(t: u64, key: u16, instance: &str) -> Rec {
        rec(
            t,
            Ev::KeyEffectExpired {
                key,
                instance: instance.into(),
            },
        )
    }

    fn frame(t: u64, key: u16, delta: u64) -> Rec {
        Rec {
            t_ms: t,
            source: Source::MockDevice,
            ev: Ev::Frame {
                key,
                writes: 0,
                delta,
                hash: None,
            },
        }
    }

    fn ok_journey(code: Option<i64>, flash: Rgb) -> Vec<Rec> {
        vec![
            started(10, 1, OK),
            effect(20, 3, "fx-1", "pulse", RUNNING_YELLOW, None),
            exited(3010, 1, code, false),
            effect(3020, 3, "fx-2", "flash", flash, Some(5)),
            cleared(4300, 3),
        ]
    }

    #[test]
    fn answers_are_parsed() {
        assert_eq!(parse_answer("y\n"), Some(Answer::Yes));
        assert_eq!(parse_answer(" YES "), Some(Answer::Yes));
        assert_eq!(parse_answer("n"), Some(Answer::No));
        assert_eq!(parse_answer("skip"), Some(Answer::Skip));
        assert_eq!(parse_answer("\n"), Some(Answer::Continue));
        assert_eq!(parse_answer("maybe"), None);
    }

    #[test]
    fn a_yes_alone_never_passes() {
        let missing = Evidence::Missing("nothing".into(), Vec::new());
        let matches = Evidence::Matches(Vec::new());
        let contradicts = Evidence::Contradicts("exit 1".into(), Vec::new());
        assert_eq!(
            verdict(Some(Answer::Yes), &missing, false).0,
            Verdict::Inconclusive
        );
        assert_eq!(
            verdict(Some(Answer::Yes), &contradicts, false).0,
            Verdict::Fail
        );
        assert_eq!(verdict(Some(Answer::Yes), &matches, false).0, Verdict::Pass);
        assert!(
            verdict(Some(Answer::Yes), &matches, false)
                .1
                .contains("owner")
        );
        // `--mock`: the tool said "y", nobody looked.
        let (auto, why) = verdict(Some(Answer::Yes), &matches, true);
        assert_eq!(auto, Verdict::Pass);
        assert!(!why.contains("owner"), "{why}");
        assert!(
            why.contains("simulated") && why.contains("no one looked"),
            "{why}"
        );
        assert_eq!(verdict(Some(Answer::No), &matches, false).0, Verdict::Fail);
        assert_eq!(
            verdict(Some(Answer::Skip), &matches, false).0,
            Verdict::Inconclusive
        );
        assert_eq!(verdict(None, &matches, false).0, Verdict::Pass);
    }

    #[test]
    fn press_and_release_in_order() {
        let both = [action(1, PRESS_PRESSED), action(80, PRESS_RELEASED)];
        assert!(matches!(press_release(&both), Evidence::Matches(_)));
        assert!(matches!(press_release(&both[..1]), Evidence::Missing(..)));
        assert!(matches!(press_release(&[]), Evidence::Missing(..)));
    }

    #[test]
    fn only_the_expected_gesture_may_run() {
        let double = [
            action(400, GestureKind::Double.action()),
            Rec {
                t_ms: 399,
                source: Source::AgentLog,
                ev: Ev::Gesture {
                    key: Some(2),
                    gesture: "DoubleClick".into(),
                },
            },
        ];
        assert!(matches!(
            gesture(&double, GestureKind::Double),
            Evidence::Matches(_)
        ));
        // Recognised as two single presses.
        let two_clicks = [
            action(300, GestureKind::Single.action()),
            action(700, GestureKind::Single.action()),
        ];
        assert!(matches!(
            gesture(&two_clicks, GestureKind::Double),
            Evidence::Contradicts(..)
        ));
        // The log disagrees with the action.
        let wrong_log = [
            action(800, GestureKind::Long.action()),
            Rec {
                t_ms: 700,
                source: Source::AgentLog,
                ev: Ev::Gesture {
                    key: Some(2),
                    gesture: "Click".into(),
                },
            },
        ];
        assert!(matches!(
            gesture(&wrong_log, GestureKind::Long),
            Evidence::Contradicts(..)
        ));
        assert!(matches!(
            gesture(&[], GestureKind::Single),
            Evidence::Missing(..)
        ));
    }

    #[test]
    fn a_terminal_journey_needs_its_exit_pulse_flashes_and_restore() {
        let good = ok_journey(Some(0), SUCCESS_GREEN);
        assert!(matches!(
            terminal_journey(&good, OK, Ending::Code(0), SUCCESS_GREEN, 5),
            Evidence::Matches(_)
        ));
        // Wrong exit code.
        let wrong = ok_journey(Some(1), SUCCESS_GREEN);
        assert!(matches!(
            terminal_journey(&wrong, OK, Ending::Code(0), SUCCESS_GREEN, 5),
            Evidence::Contradicts(..)
        ));
        // Red instead of green.
        let red = ok_journey(Some(0), FAILURE_RED);
        assert!(matches!(
            terminal_journey(&red, OK, Ending::Code(0), SUCCESS_GREEN, 5),
            Evidence::Contradicts(..)
        ));
        // Still flashing.
        assert!(matches!(
            terminal_journey(&good[..4], OK, Ending::Code(0), SUCCESS_GREEN, 5),
            Evidence::Missing(..)
        ));
        // No pulse before the result.
        let mut no_pulse = good.clone();
        no_pulse.remove(1);
        assert!(matches!(
            terminal_journey(&no_pulse, OK, Ending::Code(0), SUCCESS_GREEN, 5),
            Evidence::Contradicts(..)
        ));
        // Nothing at all.
        assert!(matches!(
            terminal_journey(&[], OK, Ending::Code(0), SUCCESS_GREEN, 5),
            Evidence::Missing(..)
        ));
    }

    fn cancel_journey(after: usize) -> Vec<Rec> {
        vec![
            started(10, 4, LONG),
            effect(20, 5, "fx-1", "pulse", RUNNING_YELLOW, None),
            action(5000, CANCEL_PRESSED),
            rec(
                5010,
                Ev::ProcessCheck {
                    phase: "before cancel".into(),
                    matching: 1,
                },
            ),
            rec(5020, Ev::CancelRequested { sessions: vec![4] }),
            exited(5030, 4, None, true),
            effect(5040, 5, "fx-2", "flash", CANCELLED_GREY, Some(2)),
            cleared(5600, 5),
            rec(
                6520,
                Ev::ProcessCheck {
                    phase: "after cancel".into(),
                    matching: after,
                },
            ),
        ]
    }

    #[test]
    fn a_cancel_needs_the_stop_the_grey_flashes_and_no_process_left() {
        assert!(matches!(
            cancelled(&cancel_journey(0)),
            Evidence::Matches(_)
        ));
        assert!(matches!(
            cancelled(&cancel_journey(1)),
            Evidence::Contradicts(..)
        ));
        // Exited by itself instead of being stopped.
        let mut natural = cancel_journey(0);
        natural[5] = exited(5030, 4, Some(0), false);
        assert!(matches!(cancelled(&natural), Evidence::Contradicts(..)));
        // K6 never pressed.
        assert!(matches!(
            cancelled(&cancel_journey(0)[..2]),
            Evidence::Missing(..)
        ));
    }

    fn overlap_journey(second_start: u64) -> Vec<Rec> {
        let first_exit = 3000;
        let second_exit = second_start + 3000;
        let mut recs = vec![
            started(0, 7, OVERLAP),
            effect(10, 7, "fx-1", "pulse", RUNNING_YELLOW, None),
            started(second_start, 8, OVERLAP),
            effect(second_start + 10, 7, "fx-2", "pulse", RUNNING_YELLOW, None),
            exited(first_exit, 7, Some(0), false),
            effect(first_exit + 10, 7, "fx-3", "flash", SUCCESS_GREEN, Some(5)),
        ];
        // The older flash runs out (no message: derived from endsMs); the
        // simulated device shows the newer pulse again.
        if first_exit + 1200 < second_exit {
            recs.push(expired(first_exit + 1210, 7, "fx-3"));
            recs.push(frame(first_exit + 1300, 7, 1));
        }
        recs.extend([
            exited(second_exit, 8, Some(0), false),
            effect(second_exit + 10, 7, "fx-4", "flash", SUCCESS_GREEN, Some(5)),
            expired(second_exit + 1210, 7, "fx-4"),
        ]);
        recs.sort_by_key(|r| r.t_ms);
        recs
    }

    #[test]
    fn overlapping_runs_each_show_their_own_result() {
        let evidence = overlap(&overlap_journey(2000));
        let Evidence::Matches(lines) = evidence else {
            panic!("{evidence:?}")
        };
        assert!(lines.last().unwrap().contains("came back"), "{lines:?}");
        // The second press after the first run ended: no overlap.
        assert!(matches!(
            overlap(&overlap_journey(3500)),
            Evidence::Missing(..)
        ));
        // A red flash on an exit-0 key.
        let mut red = overlap_journey(2000);
        red.push(effect(9000, 7, "fx-9", "flash", FAILURE_RED, Some(5)));
        assert!(matches!(overlap(&red), Evidence::Contradicts(..)));
        // Pressed once.
        assert!(matches!(
            overlap(&overlap_journey(2000)[..2]),
            Evidence::Missing(..)
        ));
    }

    #[test]
    fn latencies_pair_simulated_input_with_its_action() {
        let tool = |t: u64, key: u16, input: &str| Rec {
            t_ms: t,
            source: Source::Tool,
            ev: Ev::SimulatedInput {
                key,
                input: input.into(),
            },
        };
        let recs = [
            tool(100, 1, "press"),
            action(112, PRESS_PRESSED),
            tool(250, 1, "release"),
            action(259, PRESS_RELEASED),
            tool(300, 2, "press"),
            tool(900, 6, "press"),
            action(930, CANCEL_PRESSED),
        ];
        assert_eq!(input_latencies(&recs), vec![12, 9, 30]);
    }

    #[test]
    fn frame_intervals_follow_one_instance() {
        let recs = [
            effect(0, 3, "fx-1", "pulse", RUNNING_YELLOW, None),
            // Within the grace: may still be the previous image.
            frame(20, 3, 1),
            frame(100, 3, 1),
            frame(200, 3, 1),
            frame(310, 3, 1),
            // Two images in one poll: not an interval.
            frame(500, 3, 2),
            frame(600, 3, 1),
            effect(700, 3, "fx-2", "flash", SUCCESS_GREEN, Some(5)),
            frame(760, 3, 1),
            frame(880, 3, 1),
            expired(1900, 3, "fx-2"),
            frame(1910, 3, 1),
        ];
        let (pulse, flash) = frame_intervals(&recs);
        assert_eq!(pulse, vec![100, 110, 100]);
        assert_eq!(flash, vec![120]);
        // 100 → 600 ms: 500 ms over 5 images.
        assert_eq!(pulse_means(&recs), vec![100]);
        assert_eq!(write_rate(&recs), (10, 9));
        assert_eq!(flash_writes(&recs), vec![(3, 5, 3)]);
        let s = stats(&pulse).unwrap();
        assert_eq!((s.n, s.min, s.median, s.max), (3, 100, 100, 110));
        assert_eq!(stats(&[]), None);
    }

    #[test]
    fn performance_on_hardware_is_inconclusive_without_device_data() {
        let samples = [(1000, 2.5, 40_000), (2000, 3.5, 41_000)];
        assert!(matches!(
            performance(&[], &samples, false),
            Evidence::Missing(..)
        ));
        assert!(matches!(performance(&[], &[], true), Evidence::Missing(..)));
    }

    /// A line the agent logged in a `--mock` run (`apps/agent/src/perf.rs`).
    const PERF_LINE: &str = "2026-12-16T06:46:47.712200Z  INFO deckpilot_agent::perf: perf \
        run=0112af71b75a seq=2 uptime_ms=2010 unix_ms=1797403607712 window_ms=1000 inputs=3 \
        input_queue=n:3,p50:22us,p95:22us,max:28us dispatch=n:2,p50:27us,p95:27us,max:2231us \
        gesture=n:2,p50:137762us,p95:137762us,max:367267us action=n:2,p50:611us,p95:611us,max:850us \
        detached=- frames=0 frame_lag=- images=0 image_queue=- flushes=0 flush=- brightness=0";

    fn perf(t: u64, images: u64, dispatch_p50_us: u64) -> Rec {
        let timing = |p50_us| PerfTiming {
            n: 2,
            p50_us,
            p95_us: p50_us * 2,
            max_us: p50_us * 3,
        };
        rec(
            t,
            Ev::AgentPerf {
                seq: t / 1000,
                uptime_ms: t,
                unix_ms: 1_000_000 + t,
                window_ms: 1000,
                window_end_t_ms: Some(t),
                counts: [
                    ("images".to_owned(), images),
                    ("flushes".to_owned(), images),
                ]
                .into_iter()
                .collect(),
                timings: [
                    ("dispatch".to_owned(), timing(dispatch_p50_us)),
                    ("action".to_owned(), timing(500)),
                    ("flush".to_owned(), timing(300)),
                ]
                .into_iter()
                .collect(),
            },
        )
    }

    #[test]
    fn agent_perf_lines_of_this_run_are_parsed() {
        let Some(Ev::AgentPerf {
            seq,
            uptime_ms,
            window_ms,
            window_end_t_ms,
            counts,
            timings,
            ..
        }) = parse_perf_line(PERF_LINE, "0112af71b75a", 1_797_403_600_000)
        else {
            panic!("not parsed");
        };
        assert_eq!((seq, uptime_ms, window_ms), (2, 2010, 1000));
        assert_eq!(window_end_t_ms, Some(7712), "placed on the tool's clock");
        assert_eq!(counts.get("inputs"), Some(&3));
        assert_eq!(counts.get("images"), Some(&0));
        assert_eq!(
            timings.get("dispatch"),
            Some(&PerfTiming {
                n: 2,
                p50_us: 27,
                p95_us: 27,
                max_us: 2231
            })
        );
        assert!(!timings.contains_key("flush"), "`-`: no sample");
        assert_eq!(parse_perf_line(PERF_LINE, "another-run", 0), None);
        assert_eq!(
            parse_perf_line(
                "INFO deckpilot_agent::perf: performance counters on run=x",
                "x",
                0
            ),
            None
        );
        // Not a log line of interest otherwise.
        assert_eq!(classify_log_line(PERF_LINE, &[]), None);
    }

    #[test]
    fn agent_side_counters_decide_h11_on_hardware() {
        let samples = [(1000, 2.5, 40_000), (2000, 3.5, 41_000)];
        let recs = vec![perf(1000, 12, 400), perf(2000, 30, 600), perf(3000, 8, 500)];
        let side = agent_side(&recs).unwrap();
        assert_eq!(side.windows, 3);
        assert_eq!(side.totals.get("images"), Some(&50));
        assert_eq!(side.peaks_per_second.get("images"), Some(&30));
        let dispatch = side.timings.get("dispatch").unwrap();
        assert_eq!(
            (dispatch.n, dispatch.p50_us),
            (6, 500),
            "median of the windows"
        );
        assert_eq!((dispatch.worst_p95_us, dispatch.max_us), (1200, 1800));

        let evidence = performance(&recs, &samples, false);
        let Evidence::Matches(lines) = &evidence else {
            panic!("{evidence:?}");
        };
        assert!(
            lines.iter().any(|l| l.starts_with("agent-side flush")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("photons")),
            "says what is not measured: {lines:?}"
        );

        // Too many writes in a second: a contradiction, on hardware too.
        let busy = vec![perf(1000, 75, 400)];
        assert!(matches!(
            performance(&busy, &samples, false),
            Evidence::Contradicts(why, _) if why.contains("75 key images")
        ));
        // Only layout draws: images, but no input reached an action.
        let mut draws = perf(1000, 15, 400);
        if let Ev::AgentPerf { timings, .. } = &mut draws.ev {
            timings.remove("dispatch");
            timings.remove("action");
        }
        let draws = vec![draws];
        assert!(matches!(
            performance(&draws, &samples, false),
            Evidence::Missing(why, _) if why.contains("no dispatch, no action")
        ));
        // Presses, but nothing written.
        let mut idle = perf(1000, 0, 400);
        if let Ev::AgentPerf { timings, .. } = &mut idle.ev {
            timings.remove("flush");
        }
        assert!(matches!(
            performance(&[idle], &samples, false),
            Evidence::Missing(why, _) if why.contains("no key image write")
        ));
        // A slow dispatch.
        let slow = vec![perf(1000, 5, 300_000)];
        assert!(matches!(
            performance(&slow, &samples, false),
            Evidence::Contradicts(why, _) if why.contains("dispatch + action")
        ));
    }

    #[test]
    fn serials_and_programs_are_redacted() {
        let line = "2026-12-15T10:00:00.000001Z DEBUG deckpilot_agent::service::gestures: gesture \
                    device=elgato.streamdeck.mk2#AL12K1A01234 control=key 1 gesture=DoubleClick";
        let redacted = redact_line(line, &[]);
        assert!(!redacted.contains("AL12K1A01234"), "{redacted}");
        assert!(redacted.contains(&format!(
            "device=elgato.streamdeck.mk2#{}",
            hash_serial("AL12K1A01234")
        )));
        // Known serials anywhere, `serial=` and programs.
        let line =
            "WARN x: lost AL12K1A01234 serial=XYZ987 program=/Users/me/bin/deploy arguments=2";
        let redacted = redact_line(line, &["AL12K1A01234".into()]);
        assert!(!redacted.contains("AL12K1A01234"), "{redacted}");
        assert!(!redacted.contains("XYZ987"), "{redacted}");
        assert!(!redacted.contains("/Users/me"), "{redacted}");
        assert!(
            redacted.contains("program=deploy arguments=2"),
            "{redacted}"
        );
        // Idempotent.
        assert_eq!(redact_line(&redacted, &["AL12K1A01234".into()]), redacted);
        assert_eq!(hash_serial("A").len(), 11);
        // Debug-formatted ids keep their quotes.
        let line = r#"WARN x: ran device=Some("elgato.streamdeck.mk2#SIM-1") reason=r"#;
        let redacted = redact_line(line, &[]);
        assert!(!redacted.contains("SIM-1"), "{redacted}");
        assert!(
            redacted.contains(&format!("#{}\") reason", hash_serial("SIM-1"))),
            "{redacted}"
        );
    }

    #[test]
    fn only_the_tests_own_arguments_are_written() {
        let ok: Vec<String> = OK.args.iter().map(|a| (*a).to_owned()).collect();
        assert_eq!(redact_args(&ok), "-c sleep 3; exit 0");
        let other = vec!["-c".to_owned(), "curl -H 'token: x'".to_owned()];
        assert_eq!(redact_args(&other), "<2 arguments redacted>");
        assert_eq!(redact_program("/Users/me/bin/deploy"), "deploy");
        assert_eq!(redact_title("secret project"), "<title redacted>");
        assert_eq!(redact_title(LONG.title), "K5 LONG");
    }

    #[test]
    fn log_lines_become_gestures_or_redacted_lines() {
        let gesture_line = "2026-12-15T10:00:00.1Z DEBUG deckpilot_agent::service::gestures: gesture \
                            device=elgato.streamdeck.mk2#SER1 control=key 1 gesture=LongPress";
        assert_eq!(
            classify_log_line(gesture_line, &[]),
            Some(Ev::Gesture {
                key: Some(2),
                gesture: "LongPress".into()
            })
        );
        let stale = "2026-12-15T10:00:00.1Z DEBUG deckpilot_agent::service::gestures: stale gesture dropped \
                     device=elgato.streamdeck.mk2#SER1 control=key 1 gesture=Click";
        let Some(Ev::Log { level, line }) = classify_log_line(stale, &[]) else {
            panic!()
        };
        assert_eq!(level, "debug");
        assert!(!line.contains("SER1"), "{line}");
        let started = "2026-12-15T10:00:00.1Z  INFO deckpilot_agent::terminal: terminal session started \
                       session=1 program=/bin/sh arguments=2 origin=Action";
        assert!(matches!(
            classify_log_line(started, &[]),
            Some(Ev::Log { .. })
        ));
        let noise = "2026-12-15T10:00:00.1Z DEBUG hyper::client: connecting";
        assert_eq!(classify_log_line(noise, &[]), None);
        assert_eq!(classify_log_line("no level here", &[]), None);
    }

    #[test]
    fn descendants_of_the_agent_are_found() {
        let table = parse_process_table(
            "  100     1 deckpilot-agent --headless\n\
               200   100 /bin/sh -c sleep 60\n\
               201   200 sleep 60\n\
               300     1 sleep 60\n\
               bad line\n",
        );
        assert_eq!(table.len(), 4);
        assert_eq!(descendants_matching(&table, 100, "sleep 60"), 2);
        assert_eq!(descendants_matching(&table, 999, "sleep 60"), 0);
        assert_eq!(parse_ps_sample("  3.4 51234\n"), Some((3.4, 51234)));
        assert_eq!(parse_ps_sample("  3,4 51234\n"), Some((3.4, 51234)));
        assert_eq!(parse_ps_sample(""), None);
    }

    #[test]
    fn the_test_profile_is_valid() {
        let catalog = ModelCatalog::builtin();
        let profile = effects_profile(&catalog, &std::env::temp_dir());
        if cfg!(windows) && !terminal::WINDOWS_SESSIONS {
            // Terminal sessions are off on Windows until its §4f checks:
            // the tool says so instead of running without K3-K6.
            let error = profile.unwrap_err();
            assert!(error.contains("the Terminal module is disabled"), "{error}");
            return;
        }
        let profile = profile.unwrap();
        let layout = &profile.layouts[0];
        let page = &layout.pages[0];
        assert_eq!(page.bindings.len(), 2 + 3 + 4 + 1);
        assert_eq!(page.gestures.len(), 1);
        assert!(
            terminal_settings()
                .config
                .get(terminal::ALLOW_SESSIONS)
                .is_some()
        );
    }
}
