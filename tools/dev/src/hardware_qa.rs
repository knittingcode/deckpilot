//! The harness both physical Stream Deck QA tools share (`hardware-test`
//! and `hardware-effects`, `docs/hardware-qa.md`): the test agent and its
//! isolation, the run id and report format, prompts, the key action the
//! test profiles bind, redaction of serials and paths, and cleanup on
//! Ctrl+C and panics.
//!
//! Safety rules every tool follows through this module:
//!
//! - **Isolation.** The agent runs on a data directory of its own, which
//!   is deleted and made again only when it is empty or carries
//!   [`MARKER`]; never the user's data directory, the development
//!   session's (`.dev/data`), the home directory, the checkout or a
//!   directory containing one of them. No `DECKPILOT_*` variable of the
//!   caller reaches the agent, except the data directory this module sets.
//! - **One owner.** On hardware, a run refuses to start while another
//!   program that may hold the Stream Deck runs ([`competing_processes`]),
//!   and stops early when the agent reports the device busy.
//! - **Cleanup.** The agent is shut down (it clears its keys and releases
//!   the HID handle) when the tool ends, panics or is interrupted with
//!   Ctrl+C ([`Cleanup`]); after a shutdown that does not finish in 10 s
//!   it is killed.
//! - **No identifiers.** Serials are written as [`hash_serial`] and paths
//!   under the home directory as `~` in reports, events and the agent's
//!   logs, which are rewritten when the tool ends ([`redact_logs`]).

use std::collections::BTreeSet;
use std::io::{BufRead as _, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deckpilot_core::{ActionInstance, ActionParameters, ActionRegistry, LayoutStatus, Profile};
use deckpilot_device::{ConnectionState, DeviceAvailability};
use deckpilot_ipc::live_preview::frame_hash;
use deckpilot_ipc::{
    AgentClient, AgentPaths, AgentStatus, ClientKind, DeviceInfo, KeyMaterial, Request, Response,
};
use deckpilot_storage::DatabaseKey;

/// The password of every test configuration (a throwaway database).
pub(crate) const PASSWORD: &str = "deckpilot-hardware-test";
pub(crate) const MK2: &str = "elgato.streamdeck.mk2";

/// The version of `report.md` and `events.jsonl`. Raised whenever a field,
/// a step id or a section changes meaning, so reports of different runs
/// are compared only when they agree.
///
/// - 1: the reports before this field (no run id, raw serials in
///   `hardware-test`).
/// - 2: run id, monotonic `t_ms` per step, hashed serials, step ids of the
///   physical QA plan (`docs/hardware-qa.md`).
pub(crate) const REPORT_FORMAT: u32 = 2;

/// Written into every test data directory: a directory is only ever
/// deleted when it is empty or has this file.
pub(crate) const MARKER: &str = ".deckpilot-hardware-qa";

/// How long a shutdown of the test agent may take before it is killed.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

// ---------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------

/// One run of a tool: its id, written into the report, every event and
/// the agent's environment, and its monotonic start.
#[derive(Debug, Clone)]
pub(crate) struct Run {
    /// 12 hex digits, random.
    pub id: String,
    /// The wall clock at the start, in Unix milliseconds: only to place
    /// the run in time; durations always come from [`Run::start`].
    pub started_unix_ms: u64,
    pub start: Instant,
}

impl Run {
    pub(crate) fn new() -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
        Self {
            id,
            started_unix_ms: unix_ms(),
            start: Instant::now(),
        }
    }

    /// Milliseconds since the start (monotonic).
    pub(crate) fn t_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// The first lines of a report: what ran, where and how, so that two
    /// reports can be compared.
    pub(crate) fn header(&self, tool: &str, root: &Path, options: &str, mock: bool) -> String {
        format!(
            "<!-- deckpilot-hardware-report tool={tool} format={REPORT_FORMAT} run={} -->\n\
             | Field | Value |\n| ----- | ----- |\n\
             | Tool | `deckpilot-dev {tool}` {options} |\n\
             | Report format | {REPORT_FORMAT} |\n\
             | Run id | `{}` |\n\
             | Started | {} (Unix ms {}) |\n\
             | DeckPilot | {} (checkout {}) |\n\
             | System | {} {} |\n\
             | Device | {} |",
            self.id,
            self.id,
            chrono::DateTime::from_timestamp_millis(
                i64::try_from(self.started_unix_ms).unwrap_or(0)
            )
            .map_or_else(String::new, |t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
            self.started_unix_ms,
            env!("CARGO_PKG_VERSION"),
            checkout(root),
            std::env::consts::OS,
            std::env::consts::ARCH,
            if mock {
                "**simulated MK.2 (procedure check, not a hardware test)**"
            } else {
                "physical device"
            },
        )
    }
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The checkout's commit, `+dirty` when it has uncommitted changes.
fn checkout(root: &Path) -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    match git(&["rev-parse", "--short=10", "HEAD"]) {
        Some(commit) => {
            let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
                .is_some_and(|s| !s.is_empty());
            format!("`{commit}{}`", if dirty { "+dirty" } else { "" })
        }
        None => "unknown".into(),
    }
}

// ---------------------------------------------------------------------
// Prompts
// ---------------------------------------------------------------------

/// Writes `text` without a line break and flushes it, so the prompt is on
/// screen (or in a pipe) before the tool waits for an answer.
pub(crate) fn write_prompt(out: &mut impl Write, text: &str) -> std::io::Result<()> {
    write!(out, "{text}")?;
    out.flush()
}

/// Shows `text` and reads one line; `None` at the end of the input.
pub(crate) fn prompt(text: &str) -> Option<String> {
    let _ = write_prompt(&mut std::io::stdout().lock(), text);
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}

// ---------------------------------------------------------------------
// The key action of the test profiles
// ---------------------------------------------------------------------

/// The action a test key runs to report a press, release or gesture: Clear
/// Key Effect (`key-effects.clear`) with its defaults, which ends the
/// effects its own run set on the pressed key. A key press sets none, so
/// it changes nothing and succeeds, and its `actionCompleted` event
/// carries `name`. Unlike Log message (`general.log`, declared for Multi
/// Action steps and workflow nodes only), it is declared for key presses
/// and gestures, so the agent logs no context warning
/// (`docs/action-contexts.md`).
pub(crate) fn probe_action(
    registry: &ActionRegistry,
    name: &str,
) -> Result<ActionInstance, String> {
    registry
        .create_instance(
            name,
            deckpilot_modules::key_effects::clear_id(),
            &ActionParameters::new(),
        )
        .map_err(|e| format!("{name}: {e}"))
}

// ---------------------------------------------------------------------
// The test data directory
// ---------------------------------------------------------------------

/// `path` absolute, with `.` and `..` resolved as far as it exists.
fn normalize(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    // The part that exists, resolved (e.g. macOS's /var → /private/var).
    let mut existing = out.clone();
    let mut rest = Vec::new();
    while !existing.exists() {
        match existing.file_name() {
            Some(name) => rest.push(name.to_owned()),
            None => break,
        }
        if !existing.pop() {
            break;
        }
    }
    let mut resolved = existing.canonicalize().unwrap_or(existing);
    for name in rest.into_iter().rev() {
        resolved.push(name);
    }
    resolved
}

/// The directories a test data directory must not be, be inside or
/// contain: the user's DeckPilot data, the development session's.
/// `home` and `root` (the checkout) must not be it or be inside it.
pub(crate) fn protected_dirs(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut data = vec![root.join(".dev/data")];
    if let Ok(paths) = AgentPaths::resolve_default() {
        data.push(paths.data_dir);
    }
    let mut others = vec![root.to_owned()];
    if let Some(home) = home_dir() {
        others.push(home);
    }
    (data, others)
}

/// Why `dir` must not be used as a test data directory, if it must not.
pub(crate) fn protected_problem(
    dir: &Path,
    data: &[PathBuf],
    others: &[PathBuf],
) -> Option<String> {
    let dir = normalize(dir);
    if dir.parent().is_none() {
        return Some(format!("{} is a file system root", dir.display()));
    }
    for protected in data {
        let protected = normalize(protected);
        if dir.starts_with(&protected) || protected.starts_with(&dir) {
            return Some(format!(
                "{} is, contains or lies inside a real DeckPilot data directory ({})",
                dir.display(),
                protected.display()
            ));
        }
    }
    for protected in others {
        let protected = normalize(protected);
        if protected.starts_with(&dir) {
            return Some(format!(
                "{} is or contains {}",
                dir.display(),
                protected.display()
            ));
        }
    }
    None
}

/// Makes `dir` a new, empty test data directory with [`MARKER`]. An
/// existing one is deleted only if it is empty or carries [`MARKER`]: a
/// directory with an agent's data but no marker may be someone's real
/// data (another checkout's `.dev/data`, say), so it is refused.
pub(crate) fn prepare_dir(root: &Path, dir: &Path) -> Result<(), String> {
    let (data, others) = protected_dirs(root);
    if let Some(problem) = protected_problem(dir, &data, &others) {
        return Err(format!(
            "refusing the data directory: {problem}; choose another --dir"
        ));
    }
    if dir.exists() {
        let ours = dir.join(MARKER).is_file();
        let empty = std::fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .next()
            .is_none();
        if !ours && !empty {
            return Err(format!(
                "{} is not empty and not from an earlier test run; choose another --dir",
                dir.display()
            ));
        }
        std::fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join(MARKER),
        "A data directory of deckpilot-dev hardware-test or hardware-effects; \
         the next run deletes it.\n",
    )
    .map_err(|e| e.to_string())
}

/// `--name <value>` of `args`.
pub(crate) fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

/// The agent to test: `--agent <path>`, else the debug build in
/// `$CARGO_TARGET_DIR`, else in `target/` of the checkout.
pub(crate) fn agent_binary(root: &Path, explicit: Option<&str>) -> Result<PathBuf, String> {
    let name = format!("deckpilot-agent{}", std::env::consts::EXE_SUFFIX);
    if let Some(path) = explicit {
        let path = PathBuf::from(path);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!("--agent {} is not a file", path.display()))
        };
    }
    let candidates: Vec<PathBuf> = std::env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map(|dir| PathBuf::from(dir).join("debug").join(&name))
        .into_iter()
        .chain([root.join("target/debug").join(&name)])
        .collect();
    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .ok_or_else(|| {
            format!(
                "no agent at {}; run `cargo build -p deckpilot-agent` first or pass --agent <path>",
                candidates
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(" or ")
            )
        })
}

// ---------------------------------------------------------------------
// The test agent
// ---------------------------------------------------------------------

/// A running test agent: its process id, process and data directory.
type Running = (u32, Arc<Mutex<Child>>, AgentPaths);

/// Agents running now, for [`Cleanup`]'s Ctrl+C handler.
static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a test agent is started with.
#[derive(Debug, Clone)]
pub(crate) struct Launch {
    pub binary: PathBuf,
    pub mock: bool,
    /// Extra arguments, e.g. `--log-level debug`.
    pub args: Vec<String>,
    /// Extra environment, after every inherited `DECKPILOT_*` variable
    /// was removed.
    pub env: Vec<(String, String)>,
}

/// A test agent on a data directory of its own. Shut down when stopped or
/// dropped (also while a panic unwinds).
pub(crate) struct Agent {
    child: Arc<Mutex<Child>>,
    pid: u32,
    pub(crate) paths: AgentPaths,
}

impl Agent {
    pub(crate) fn start(launch: &Launch, dir: &Path) -> Result<Self, String> {
        let mut command = Command::new(&launch.binary);
        command.arg("--headless");
        if launch.mock {
            // Only the simulated MK.2: a plugged-in Stream Deck must not be
            // the device the procedure finds.
            command.args(["--mock-devices", "mk2", "--no-usb"]);
        }
        command.args(&launch.args);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("DECKPILOT_") {
                command.env_remove(name);
            }
        }
        command.envs(launch.env.iter().map(|(k, v)| (k, v)));
        // Appended: a restarted agent's output follows the first one's.
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("agent-output.log"))
            .map_err(|e| e.to_string())?;
        // Spawned while holding the list of running agents, so that a
        // signal between the spawn and the push cannot miss this agent:
        // the handler waits for the lock.
        let mut running = lock(&RUNNING);
        let child = command
            .env(deckpilot_ipc::paths::DATA_DIR_ENV, dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log)
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        let child = Arc::new(Mutex::new(child));
        let paths = AgentPaths::in_dir(dir);
        running.push((pid, child.clone(), paths.clone()));
        drop(running);
        let agent = Self { child, pid, paths };
        agent.wait(Duration::from_secs(20), "the agent to start", |_| true)?;
        Ok(agent)
    }

    pub(crate) fn request(&self, request: Request) -> Result<Response, String> {
        request_at(&self.paths, request)
    }

    /// The agent's status. Every device in it is noted for redaction at
    /// once, so that a run that fails right after (a busy device, a
    /// timeout) still redacts its serial, e.g. the `device-<serial>` thread
    /// in a panic line.
    pub(crate) fn status(&self) -> Result<AgentStatus, String> {
        match self.request(Request::GetStatus)? {
            Response::Status { status } => {
                note_devices(&status.devices);
                Ok(*status)
            }
            other => Err(format!("unexpected {other:?}")),
        }
    }

    pub(crate) fn wait(
        &self,
        timeout: Duration,
        what: &str,
        condition: impl Fn(&AgentStatus) -> bool,
    ) -> Result<AgentStatus, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(status) = self.status()
                && condition(&status)
            {
                return Ok(status);
            }
            if matches!(lock(&self.child).try_wait(), Ok(Some(_))) {
                return Err(format!(
                    "the agent ended while waiting for {what} (see agent-output.log)"
                ));
            }
            if Instant::now() > deadline {
                return Err(format!("timed out waiting for {what}"));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Waits for a connected device; stops early when the agent reports a
    /// device it cannot open because another program holds it or the
    /// system refuses access.
    pub(crate) fn wait_for_device(&self, timeout: Duration) -> Result<AgentStatus, String> {
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.wait(
                deadline.saturating_duration_since(Instant::now()),
                "a connected Stream Deck",
                |_| true,
            )?;
            if first_device(&status).is_some() {
                return Ok(status);
            }
            if let Some(problem) = device_blocker(&status) {
                return Err(problem);
            }
            if Instant::now() > deadline {
                return Err("timed out waiting for a connected Stream Deck".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub(crate) fn unlock(&self, key: &DatabaseKey) -> Result<(), String> {
        self.request(Request::Unlock {
            key: KeyMaterial::new(key.to_hex()),
        })
        .map(|_| ())
    }

    /// The agent's process id.
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Shuts the agent down (it clears its keys), killing it after
    /// [`SHUTDOWN_TIMEOUT`].
    pub(crate) fn stop(self) {
        drop(self);
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        lock(&RUNNING).retain(|(pid, _, _)| *pid != self.pid);
        shutdown(&self.child, &self.paths);
    }
}

fn request_at(paths: &AgentPaths, request: Request) -> Result<Response, String> {
    runtime().block_on(async {
        let mut client = AgentClient::connect(paths, ClientKind::Other)
            .await
            .map_err(|e| e.to_string())?;
        client.request(request).await.map_err(|e| e.to_string())
    })
}

fn shutdown(child: &Mutex<Child>, paths: &AgentPaths) {
    shutdown_within(child, paths, SHUTDOWN_TIMEOUT);
}

fn shutdown_within(child: &Mutex<Child>, paths: &AgentPaths, timeout: Duration) {
    if matches!(lock(child).try_wait(), Ok(Some(_))) {
        return;
    }
    let _ = request_at(paths, Request::Shutdown);
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(lock(child).try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut child = lock(child);
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) fn first_device(status: &AgentStatus) -> Option<&DeviceInfo> {
    status
        .devices
        .iter()
        .find(|d| d.state == ConnectionState::Connected)
}

pub(crate) fn shows_layout(status: &AgentStatus, profile: &Profile) -> bool {
    let layout = profile.layouts[0].id;
    status.devices.iter().any(|d| {
        d.state == ConnectionState::Connected
            && matches!(&d.layout, LayoutStatus::Compatible { layout: l, .. } if *l == layout)
    })
}

/// A device the agent sees but cannot open because another program holds
/// it or the system refuses access: the run cannot go on.
pub(crate) fn device_blocker(status: &AgentStatus) -> Option<String> {
    status.devices.iter().find_map(|d| match d.availability {
        Some(DeviceAvailability::Busy) => Some(format!(
            "{} ({}) is in use by another program: quit DeckPilot and the Elgato app, then run again",
            d.model_name,
            hash_serial(&d.id.serial)
        )),
        Some(DeviceAvailability::PermissionDenied) => Some(format!(
            "the system refuses access to {} ({}): see docs/devices.md (udev rule, Input Monitoring)",
            d.model_name,
            hash_serial(&d.id.serial)
        )),
        _ => None,
    })
}

/// Other programs that may hold the device, by file name (no paths).
pub(crate) fn competing_processes() -> Vec<String> {
    let output = Command::new(if cfg!(windows) { "tasklist" } else { "ps" })
        .args(if cfg!(windows) {
            vec![]
        } else {
            vec!["-axo", "comm"]
        })
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    competing_in(&String::from_utf8_lossy(&output.stdout))
}

/// [`competing_processes`] of a process list, one command per line.
pub(crate) fn competing_in(list: &str) -> Vec<String> {
    list.lines()
        .filter(|line| {
            let line = line.to_lowercase();
            line.contains("deckpilot-agent")
                || line.contains("stream deck")
                || line.contains("streamdeck")
        })
        .map(|line| {
            let line = line.trim();
            // `tasklist` lines start with the image name, `ps` gives paths.
            if cfg!(windows) {
                line.split("  ").next().unwrap_or(line).to_owned()
            } else {
                Path::new(line)
                    .file_name()
                    .map_or_else(|| line.to_owned(), |n| n.to_string_lossy().into_owned())
            }
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Refuses a run on hardware while [`competing_processes`] find one,
/// unless `--force`.
pub(crate) fn check_device_owner(mock: bool, force: bool) -> Result<(), String> {
    if mock {
        return Ok(());
    }
    let others = competing_processes();
    if others.is_empty() || force {
        return Ok(());
    }
    Err(format!(
        "other programs may be using the Stream Deck ({}); quit them (e.g. `make down`, \
         DeckPilot, the Elgato app) or pass --force",
        others.join(", ")
    ))
}

// ---------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------

/// Serials seen in this run, replaced wherever they appear.
static SERIALS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn note_serial(serial: &str) {
    let mut serials = lock(&SERIALS);
    if !serial.is_empty() && !serials.iter().any(|s| s == serial) {
        serials.push(serial.to_owned());
    }
}

/// Notes the serial of every device in `devices`, usable or not.
pub(crate) fn note_devices(devices: &[DeviceInfo]) {
    for device in devices {
        note_serial(&device.id.serial);
    }
}

pub(crate) fn known_serials() -> Vec<String> {
    lock(&SERIALS).clone()
}

/// A serial as it is written anywhere: `sn:` and 8 hex digits of its hash.
pub(crate) fn hash_serial(serial: &str) -> String {
    format!("sn:{}", &frame_hash(serial.as_bytes())[..8])
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// A line without serials (`device=model#serial`, `serial=…` and every
/// serial in `serials`), with programs reduced to their file name and the
/// home directory written as `~`.
pub(crate) fn redact_line(line: &str, serials: &[String]) -> String {
    redact_line_in(line, serials, home_dir().as_deref())
}

pub(crate) fn redact_line_in(line: &str, serials: &[String], home: Option<&Path>) -> String {
    let mut text = line.to_owned();
    if let Some(home) = home.map(|h| h.to_string_lossy().into_owned())
        && home.len() > 1
    {
        text = text.replace(&home, "~");
    }
    for serial in serials.iter().filter(|s| !s.is_empty()) {
        text = text.replace(serial.as_str(), &hash_serial(serial));
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some((before, token, after)) = next_token(rest) {
        out.push_str(before);
        out.push_str(&redact_token(token));
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The text before the next `key=value` token that may need redaction, the
/// token, and the text after it.
fn next_token(text: &str) -> Option<(&str, &str, &str)> {
    let start = ["device=", "serial=", "program="]
        .iter()
        .filter_map(|key| {
            text.match_indices(key)
                .find(|(i, _)| *i == 0 || !text.as_bytes()[i - 1].is_ascii_alphanumeric())
                .map(|(i, _)| i)
        })
        .min()?;
    let end = text[start..]
        .find(|c: char| c.is_whitespace() || c == ',' || c == ')' || c == '}')
        .map_or(text.len(), |n| start + n);
    Some((&text[..start], &text[start..end], &text[end..]))
}

fn redact_token(token: &str) -> String {
    let (key, value) = token.split_once('=').unwrap_or((token, ""));
    let quotes = &value[value.trim_end_matches('"').len()..];
    let value = value.trim_end_matches('"');
    let redacted = match key {
        "device" => match value.split_once('#') {
            Some((model, serial)) if !serial.starts_with("sn:") => {
                format!("device={model}#{}", hash_serial(serial))
            }
            _ => format!("device={value}"),
        },
        "serial" if value.starts_with("sn:") => format!("serial={value}"),
        "serial" => format!("serial={}", hash_serial(value)),
        _ => format!(
            "program={}",
            Path::new(value.trim_start_matches('"'))
                .file_name()
                .map_or_else(|| value.to_owned(), |n| n.to_string_lossy().into_owned())
        ),
    };
    format!("{redacted}{quotes}")
}

/// Rewrites the agent's output, its log files and the terminal audit log
/// (`logs/*.log`, `logs/*.jsonl`) in `dir` with [`redact_line`]: no
/// serial, user path or program path stays on disk.
/// Only a test data directory ([`MARKER`]) is touched, never one the run
/// refused.
pub(crate) fn redact_logs(dir: &Path) {
    if !dir.join(MARKER).is_file() {
        return;
    }
    let serials = known_serials();
    let mut files = vec![dir.join("agent-output.log")];
    if let Ok(entries) = std::fs::read_dir(dir.join("logs")) {
        files.extend(
            entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "log" || e == "jsonl")),
        );
    }
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut redacted = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            redacted.push_str(&redact_line(line, &serials));
        }
        let _ = std::fs::write(&file, redacted);
    }
}

// ---------------------------------------------------------------------
// Cleanup
// ---------------------------------------------------------------------

/// Ends a run cleanly however it ends: on Ctrl+C every test agent is shut
/// down (keys cleared, the device released), the logs are redacted and
/// the tool exits with 130; when the guard is dropped (the tool returns or
/// panics) the logs are redacted.
pub(crate) struct Cleanup {
    dir: PathBuf,
}

impl Cleanup {
    pub(crate) fn install(dir: &Path) -> Self {
        let handler_dir = dir.to_owned();
        // Ctrl-C, and (ctrlc's `termination` feature) SIGTERM and SIGHUP:
        // the agent is shut down (if it still runs) and the logs are
        // redacted. SIGKILL cannot be handled. Writes to stderr may fail
        // (a closed terminal), so they must not panic: the redaction
        // comes after them.
        let _ = ctrlc::set_handler(move || {
            let _ = writeln!(
                std::io::stderr(),
                "\ninterrupted: stopping the test agent, which clears its keys …"
            );
            let running: Vec<_> = lock(&RUNNING).drain(..).collect();
            for (_, child, paths) in running {
                shutdown(&child, &paths);
            }
            redact_logs(&handler_dir);
            let _ = writeln!(
                std::io::stderr(),
                "stopped; no report was written, the evidence so far is in {}",
                handler_dir.display()
            );
            std::process::exit(130);
        });
        Self {
            dir: dir.to_owned(),
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let running: Vec<_> = lock(&RUNNING).drain(..).collect();
        for (_, child, paths) in running {
            shutdown(&child, &paths);
        }
        redact_logs(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_is_flushed_before_the_tool_waits() {
        // A writer that keeps what was flushed: the prompt must be there
        // without a line break.
        #[derive(Default)]
        struct Probe {
            buffer: Vec<u8>,
            flushed: Vec<u8>,
        }
        impl Write for Probe {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.buffer.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.flushed.append(&mut self.buffer);
                Ok(())
            }
        }
        let mut probe = Probe::default();
        write_prompt(&mut probe, "  Is it dim? [y/n] ").unwrap();
        assert_eq!(probe.flushed, b"  Is it dim? [y/n] ");
        assert_eq!(probe.buffer, b"", "nothing left unflushed");
    }

    #[test]
    fn real_and_session_data_directories_are_refused() {
        let base = std::env::temp_dir().join(format!("hwqa-{}", uuid::Uuid::new_v4()));
        let real = base.join("Library/Application Support/io.github.knittingcode.deckpilot");
        let home = base.clone();
        let root = base.join("code/DeckPilot");
        let data = vec![real.clone(), root.join(".dev/data")];
        let others = vec![root.clone(), home.clone()];
        let refused = |dir: &Path| protected_problem(dir, &data, &others);

        assert!(refused(&real).is_some(), "the real data directory");
        assert!(refused(&real.join("logs")).is_some(), "inside it");
        assert!(
            refused(&base.join("Library")).is_some(),
            "an ancestor of it"
        );
        assert!(refused(&root.join(".dev/data")).is_some(), "the session's");
        assert!(refused(&root).is_some(), "the checkout");
        assert!(refused(&home).is_some(), "the home directory");
        assert!(refused(Path::new("/")).is_some(), "a root");
        assert!(
            refused(&root.join(".dev/data/../data")).is_some(),
            "`..` does not get around it"
        );

        assert_eq!(refused(&root.join(".dev/hardware-test")), None);
        assert_eq!(refused(&base.join("scratch/hw")), None);
    }

    #[test]
    fn only_empty_or_marked_directories_are_replaced() {
        let base = std::env::temp_dir().join(format!("hwqa-{}", uuid::Uuid::new_v4()));
        let root = base.join("checkout");
        std::fs::create_dir_all(&root).unwrap();

        let foreign = base.join("foreign");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("notes.txt"), "keep me").unwrap();
        let error = prepare_dir(&root, &foreign).unwrap_err();
        assert!(error.contains("not empty"), "{error}");
        assert!(foreign.join("notes.txt").is_file(), "nothing was deleted");

        // An agent's data without the marker: another checkout's
        // `.dev/data` or a run of a tool before the marker. Left alone.
        let unmarked = base.join("other-checkout-data");
        std::fs::create_dir_all(&unmarked).unwrap();
        std::fs::write(unmarked.join("deckpilot.db"), "db").unwrap();
        std::fs::write(unmarked.join("report.md"), "# report").unwrap();
        let error = prepare_dir(&root, &unmarked).unwrap_err();
        assert!(error.contains("not empty"), "{error}");
        assert!(
            unmarked.join("deckpilot.db").is_file(),
            "nothing was deleted"
        );
        assert!(!unmarked.join(MARKER).exists());

        let ours = base.join("ours");
        prepare_dir(&root, &ours).unwrap();
        assert!(ours.join(MARKER).is_file());
        std::fs::write(ours.join("events.jsonl"), "{}").unwrap();
        prepare_dir(&root, &ours).unwrap();
        assert!(
            !ours.join("events.jsonl").exists(),
            "an earlier run's files go"
        );
        assert!(ours.join(MARKER).is_file());

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_explicit_agent_must_exist() {
        let error =
            agent_binary(Path::new("/nonexistent"), Some("/nonexistent/agent")).unwrap_err();
        assert!(error.contains("--agent"), "{error}");
    }

    #[test]
    fn competing_programs_are_named_without_paths() {
        if cfg!(windows) {
            return;
        }
        let list = "COMM\n/usr/sbin/cfprefsd\n\
                    /Users/someone/Applications/DeckPilot.app/Contents/MacOS/deckpilot-agent\n\
                    /Applications/Elgato Stream Deck.app/Contents/MacOS/Stream Deck\n\
                    /Users/someone/code/target/debug/deckpilot-agent\n";
        assert_eq!(
            competing_in(list),
            vec!["Stream Deck".to_owned(), "deckpilot-agent".to_owned()]
        );
    }

    #[test]
    fn serials_homes_and_programs_are_redacted() {
        let home = Path::new("/Users/someone");
        let line = "WARN x: lost AL12K1A01234 serial=XYZ987 program=/Users/someone/bin/deploy \
                    data=/Users/someone/code/.dev/hardware-test arguments=2";
        let redacted = redact_line_in(line, &["AL12K1A01234".into()], Some(home));
        assert!(!redacted.contains("AL12K1A01234"), "{redacted}");
        assert!(!redacted.contains("XYZ987"), "{redacted}");
        assert!(!redacted.contains("/Users/someone"), "{redacted}");
        assert!(redacted.contains("program=deploy"), "{redacted}");
        assert!(
            redacted.contains("data=~/code/.dev/hardware-test"),
            "{redacted}"
        );
        // The agent's context warning prints the device as Debug.
        let warning = r#"WARN deckpilot_agent::service: an action ran device=Some("elgato.streamdeck.mk2#QQQ111") reason=x"#;
        let redacted = redact_line_in(warning, &[], None);
        assert!(!redacted.contains("QQQ111"), "{redacted}");
        assert_eq!(hash_serial("A").len(), 11);
    }

    #[test]
    fn a_device_that_cannot_be_used_is_still_redacted() {
        // A busy device: the run stops at `wait_for_device`, the agent's
        // thread panics; the serial must not reach the logs.
        let busy = DeviceInfo {
            id: deckpilot_device::DeviceId {
                model: deckpilot_device::DeviceModelId::new(MK2),
                serial: "BUSY-SERIAL-7".into(),
            },
            model_name: "Stream Deck MK.2".into(),
            state: ConnectionState::Disconnected,
            layout: LayoutStatus::NoProfile,
            page: None,
            source: "elgato-hid".into(),
            descriptor: None,
            previous_layout: None,
            page_id: None,
            availability: Some(DeviceAvailability::Busy),
            never_opened: true,
        };
        note_devices(std::slice::from_ref(&busy));
        let line = "thread 'device-BUSY-SERIAL-7' panicked at src/devices.rs:1:1";
        let redacted = redact_line_in(line, &known_serials(), None);
        assert!(!redacted.contains("BUSY-SERIAL-7"), "{redacted}");
        assert!(
            redacted.contains(&hash_serial("BUSY-SERIAL-7")),
            "{redacted}"
        );
        let status = AgentStatus {
            devices: vec![busy],
            ..serde_json::from_value(serde_json::json!({
                "version": "0", "protocol": 1, "pid": 1, "startedAt": 0,
                "dataDir": "", "logDir": "", "endpoint": "", "backend": "elgato-hid",
                "profiles": [], "activeProfile": null, "activeProject": null,
                "devices": [], "brightness": 50, "lastInputAt": null
            }))
            .unwrap()
        };
        let problem = device_blocker(&status).unwrap();
        assert!(!problem.contains("BUSY-SERIAL-7"), "{problem}");
    }

    #[test]
    fn redact_logs_rewrites_the_agent_output() {
        let dir = std::env::temp_dir().join(format!("hwqa-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        note_serial("SERIAL-REDACT-1");
        let line = "INFO device connected device=elgato.streamdeck.mk2#SERIAL-REDACT-1\n";
        // Not a test data directory (no marker): left alone.
        std::fs::write(dir.join("agent-output.log"), line).unwrap();
        redact_logs(&dir);
        assert_eq!(
            std::fs::read_to_string(dir.join("agent-output.log")).unwrap(),
            line
        );
        std::fs::write(dir.join(MARKER), "").unwrap();
        std::fs::write(
            dir.join("agent-output.log"),
            "INFO device connected device=elgato.streamdeck.mk2#SERIAL-REDACT-1\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("logs/agent.2026-12-16.log"),
            "thread 'device-SERIAL-REDACT-1'\n",
        )
        .unwrap();
        redact_logs(&dir);
        for file in ["agent-output.log", "logs/agent.2026-12-16.log"] {
            let text = std::fs::read_to_string(dir.join(file)).unwrap();
            assert!(!text.contains("SERIAL-REDACT-1"), "{file}: {text}");
            assert!(
                text.contains(&hash_serial("SERIAL-REDACT-1")),
                "{file}: {text}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_agent_that_does_not_stop_is_killed() {
        // A stand-in that answers no shutdown request.
        if cfg!(windows) {
            return;
        }
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id();
        let dir = std::env::temp_dir().join(format!("hwqa-{}", uuid::Uuid::new_v4()));
        let child = Mutex::new(child);
        let started = Instant::now();
        shutdown_within(
            &child,
            &AgentPaths::in_dir(&dir),
            Duration::from_millis(300),
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            matches!(lock(&child).try_wait(), Ok(Some(_))),
            "process {pid} was killed and reaped"
        );
    }
}
