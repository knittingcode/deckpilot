//! The lane's part in plugin key effects (plugin API 1.15): it begins an
//! invocation's owner when it starts it, the invocation's end ends it, and
//! a host that failed ends every effect of the plugin. Driven through the
//! real lane and supervisor with a stand-in host that speaks the host
//! protocol (no wasm guest), so a lane that stopped making these calls
//! fails here. The stand-in is a small std-only Rust program compiled once
//! per test run with `rustc` and put next to the test binary, so the
//! supervisor spawns it as it spawns the real host, in a Windows
//! `AppContainer` too (an interpreter could not run there).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use deckpilot_core::key_effects::KeyAnchor;
use deckpilot_core::{LayoutId, PageId};
use deckpilot_device::{ControlId, DeviceId, DeviceModelId};
use deckpilot_plugin_abi::capability::{RunContext, RunTrigger};
use deckpilot_plugin_abi::protocol::{Enforcement, SandboxReport};
use deckpilot_plugin_abi::{ActionOutcome, Params};
use deckpilot_plugin_broker::{
    ApprovedPermissions, Broker, MemoryAudit, PluginId, RateLimits, SystemClock,
};
use deckpilot_plugin_supervisor::{
    AbortSignal, HostCommand, HostConfig, HostError, RestartPolicy, Supervisor, SupervisorError,
};
use tokio::sync::broadcast;

use super::super::executor::key_effects::{EffectContext, PluginKeyEffects};
use super::super::executor::{Executor, Opener, OwnVariables, Transport};
use super::super::variables::PublishedVariables;
use super::{Job, Lane, LaneError, Reply, host_failed};
use crate::effects::{KeyEffectsHandle, SharedEffects};

const PLUGIN: &str = "acme.effects";

/// The stand-in host's source: it reports a full sandbox, loads anything,
/// and answers each invocation by asking for `keyEffect.set` (a scoped
/// pulse; with `crash` in argv[1], a persistent one). It answers with the
/// effect's id, or, with `crash`, exits instead, as a trapping guest's
/// host does. The supervisor writes compact JSON, read here by key.
const FAKE_HOST: &str = r###"
use std::io::{Read, Write};

const PULSE: &str = r##"{"type":"pulse","color":"#facc15","minOpacity":18,"maxOpacity":100,"cycleMs":1400,"thickness":4,"radius":8}"##;

fn read(input: &mut impl Read) -> Option<String> {
    let mut head = [0u8; 4];
    input.read_exact(&mut head).ok()?;
    let mut body = vec![0; u32::from_be_bytes(head) as usize];
    input.read_exact(&mut body).ok()?;
    String::from_utf8(body).ok()
}

fn write(output: &mut impl Write, message: &str) {
    output.write_all(&(message.len() as u32).to_be_bytes()).unwrap();
    output.write_all(message.as_bytes()).unwrap();
    output.flush().unwrap();
}

fn text<'a>(message: &'a str, key: &str) -> Option<&'a str> {
    let key = format!("\"{key}\":\"");
    let at = message.find(&key)? + key.len();
    let end = message[at..].find('"')?;
    Some(&message[at..at + end])
}

fn number(message: &str, key: &str) -> Option<u64> {
    let key = format!("\"{key}\":");
    let at = message.find(&key)? + key.len();
    message[at..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

fn main() {
    let crash = std::env::args().nth(1).as_deref() == Some("crash");
    let args = if crash {
        format!(r#"{{"effect":{PULSE},"persistentTimeoutMs":3600000}}"#)
    } else {
        format!(r#"{{"effect":{PULSE}}}"#)
    };
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    write(&mut output, r#"{"type":"ready","protocol":1,"hostVersion":"fake","engine":"none","sandbox":{"mechanism":"fake","enforcement":"full","notes":[]}}"#);
    while let Some(message) = read(&mut input) {
        match text(&message, "type") {
            Some("load") => write(&mut output, r#"{"type":"loaded","abiVersion":1}"#),
            Some("invoke") => {
                let invocation = number(&message, "invocationId").unwrap_or(0);
                write(&mut output, &format!(r#"{{"type":"call","invocationId":{invocation},"callId":1,"request":{{"op":"keyEffect.set","args":{args}}}}}"#));
                let reply = read(&mut input).unwrap_or_default();
                if crash {
                    std::process::exit(9);
                }
                let answer = text(&reply, "instance").map_or_else(|| reply.replace('"', "'"), str::to_owned);
                write(&mut output, &format!(r#"{{"type":"result","invocationId":{invocation},"outcome":{{"status":"ok","message":"{answer}"}}}}"#));
            }
            _ => std::process::exit(0),
        }
    }
}
"###;

/// The stand-in host, compiled once per test run next to the test binary
/// (where the real host runs from in CI); `None` without `rustc`.
fn fake_host() -> Option<&'static std::path::Path> {
    static HOST: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        use sha2::Digest as _;
        let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        // One build per source: named by its digest, reused, and put in
        // place by a rename so parallel test runs never see half of it.
        let digest = sha2::Sha256::digest(FAKE_HOST.as_bytes());
        let hex = digest[..8].iter().fold(String::new(), |mut hex, b| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
            hex
        });
        let name = format!("deckpilot-lane-test-host-{hex}");
        let program = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if program.is_file() {
            return Some(program);
        }
        let tag = std::process::id();
        let source = dir.join(format!("{name}-{tag}.rs"));
        let building = dir.join(format!("{name}-{tag}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&source, FAKE_HOST).ok()?;
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let built = std::process::Command::new(rustc)
            .args(["--edition", "2021", "-o"])
            .arg(&building)
            .arg(&source)
            .status();
        let _ = std::fs::remove_file(&source);
        // No `rustc` to run: skipped (or failed in CI, `have_host`). A
        // stand-in that does not compile is a bug of this test.
        let built = built.ok()?;
        assert!(built.success(), "the stand-in host does not compile");
        if std::fs::rename(&building, &program).is_err() && !program.is_file() {
            return None;
        }
        let _ = std::fs::remove_file(&building);
        Some(program)
    })
    .as_deref()
}

/// Whether the stand-in host is there. Without `rustc` a local run skips
/// these tests (saying so); in CI (`CI` set) it fails instead, so the
/// lane's wiring is never left untested unnoticed.
fn have_host() -> bool {
    if fake_host().is_some() {
        return true;
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "the stand-in host could not be compiled (rustc) in CI"
    );
    eprintln!("skipped: the stand-in host could not be compiled (no rustc)");
    false
}

struct Agent {
    effects: SharedEffects,
    plugin_effects: Arc<PluginKeyEffects>,
    commands: std::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<crate::service::Command>>,
}

impl Agent {
    fn new() -> Self {
        let now = Arc::new(AtomicU64::new(1_000));
        let clock = Arc::new(move || Duration::from_millis(now.load(Ordering::SeqCst)));
        let effects = SharedEffects::new(clock);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            plugin_effects: PluginKeyEffects::new(KeyEffectsHandle::new(effects.clone(), tx)),
            effects,
            commands: std::sync::Mutex::new(rx),
        }
    }

    fn effects(&self) -> usize {
        self.effects.lock().registry.len()
    }

    /// How many times the effects changed so far (a set, an end).
    fn changes(&self) -> usize {
        let mut commands = self.commands.lock().unwrap();
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter(|c| matches!(c, crate::service::Command::KeyEffectsChanged(_)))
            .count()
    }

    fn owners(&self) -> usize {
        self.effects.lock().registry.owners()
    }

    /// Waits until `effects()` is `n` (the lane drops the executor just
    /// after it answers).
    fn settle(&self, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.effects() != n {
            assert!(
                Instant::now() < deadline,
                "{} effects, not {n}",
                self.effects()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn trigger() -> KeyAnchor {
    KeyAnchor {
        device: DeviceId {
            model: DeviceModelId::new("elgato-stream-deck-mk2"),
            serial: "A".into(),
        },
        layout: LayoutId::new(),
        page: PageId::new(),
        control: ControlId::Key { index: 0 },
    }
}

/// A lane of a plugin granted `keyEffects` (`trigger`), whose host is the
/// stand-in in `mode`.
fn lane(mode: &str) -> (Lane, Broker) {
    let broker = Broker::new(
        Arc::new(MemoryAudit::new(100)),
        Arc::new(SystemClock::default()),
        RateLimits::default(),
    );
    let id = PluginId::new(PLUGIN).unwrap();
    broker
        .set_grants(
            &id,
            &ApprovedPermissions::from_json(r#"[{"kind":"keyEffects","scope":"trigger"}]"#)
                .unwrap(),
        )
        .unwrap();
    let command = HostCommand::new(fake_host().expect("the stand-in host")).arg(mode);
    let mut config = HostConfig::new(command, Arc::from(&b"\0asm\x01\0\0\0"[..]));
    config.require_sandbox = false;
    config.shutdown_grace = Duration::from_millis(200);
    let supervisor = Supervisor::new(
        config,
        broker.clone(),
        id,
        RestartPolicy::default(),
        Arc::new(SystemClock::default()),
    );
    (
        Lane::start(PLUGIN.into(), 1, supervisor, Arc::new(|_, _, _| {})),
        broker,
    )
}

/// A key's direct action of the plugin, with the agent's key effects.
fn job(broker: &Broker, agent: &Agent) -> (Job, mpsc::Receiver<Result<ActionOutcome, LaneError>>) {
    let (events, _) = broadcast::channel(4);
    let executor = Executor::new(
        broker.clone(),
        "Effects".into(),
        events,
        Transport::Network,
        OwnVariables {
            store: PublishedVariables::default(),
            namespace: "plugins.acme.effects".into(),
            generation: 0,
            declared: Vec::new(),
        },
        Opener::System,
    )
    .with_run(RunContext::direct(RunTrigger::Key))
    .with_key_effects(
        Some(agent.plugin_effects.clone()),
        PLUGIN,
        EffectContext {
            trigger: Some(trigger()),
            ..EffectContext::default()
        },
    );
    let (tx, rx) = mpsc::channel();
    let job = Job {
        action: "show".into(),
        params: Params::new(),
        timeout: Duration::from_secs(10),
        executor,
        abort: AbortSignal::new(),
        reply: Reply::Action(Box::new(move |result| {
            let _ = tx.send(result);
        })),
    };
    (job, rx)
}

/// The owner begins when the lane starts the invocation (nothing while it
/// is queued), the effect is set under it, and it ends when the invocation
/// finishes: the scoped pulse is gone.
#[test]
fn the_lane_begins_and_ends_an_invocations_owner() {
    if !have_host() {
        return;
    }
    let agent = Agent::new();
    let (lane, broker) = lane("answer");
    // Attached to the invocation, not yet given to the lane: nothing is
    // registered until the lane starts it.
    let (job, answer) = job(&broker, &agent);
    assert_eq!(
        agent.owners(),
        0,
        "nothing registered before the lane starts it"
    );
    lane.submit(job);
    let outcome = answer
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let ActionOutcome::Ok {
        message: Some(instance),
        ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert!(
        instance.starts_with("fx-"),
        "the set was refused: {instance}"
    );
    assert_eq!(agent.owners(), 1, "the lane began the invocation's owner");
    // Its end: the executor is dropped, the scoped pulse stops.
    agent.settle(0);
    lane.stop();
}

/// A host that fails during the invocation ends every effect of the
/// plugin, a persistent one included.
#[test]
fn a_host_that_fails_ends_the_plugins_effects() {
    if !have_host() {
        return;
    }
    let agent = Agent::new();
    let (lane, broker) = lane("crash");
    let (job, answer) = job(&broker, &agent);
    lane.submit(job);
    let result = answer.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(result, Err(LaneError::Supervisor(_))),
        "{result:?}"
    );
    assert_eq!(agent.owners(), 1, "the lane began the invocation's owner");
    agent.settle(0);
    // The persistent effect was set (one change), then ended by the host's
    // failure (another): a host that never ran would show neither.
    assert_eq!(agent.changes(), 2, "set, then ended by the failure");
    lane.stop();
}

/// The supervisor's errors that mean the host is gone end the plugin's
/// effects; a refusal before the host ran does not.
#[test]
fn host_failed_follows_the_supervisors_rule() {
    use deckpilot_plugin_abi::protocol::FatalReason;
    type Outcome = std::thread::Result<Result<(), SupervisorError>>;
    let host = |error: HostError| -> Outcome { Ok(Err(SupervisorError::Host(error))) };
    let gone = [
        HostError::Spawn(std::io::Error::other("no host")),
        HostError::ModuleTooLarge,
        HostError::Handshake("no ready".into()),
        HostError::SandboxMissing(SandboxReport {
            mechanism: "none".into(),
            enforcement: Enforcement::None,
            notes: Vec::new(),
        }),
        HostError::LoadFailed {
            detail: "x".into(),
            status: None,
        },
        HostError::Timeout { status: None },
        HostError::Aborted { status: None },
        HostError::Crashed {
            fatal: Some((FatalReason::Trap, "unreachable".into())),
            status: None,
        },
        HostError::Protocol {
            detail: "x".into(),
            status: None,
        },
        HostError::ActionMismatch {
            expected: Vec::new(),
            actual: None,
        },
        HostError::NotRunning,
    ];
    for error in gone {
        let name = format!("{error:?}");
        assert!(error.host_died(), "{name}");
        assert!(host_failed(&host(error)), "{name}");
    }
    assert!(!host_failed(&host(HostError::InvalidParams)));
    assert!(host_failed::<()>(&Ok(Err(SupervisorError::Disabled))));
    assert!(!host_failed::<()>(&Ok(Err(SupervisorError::BackingOff {
        retry_after: Duration::from_secs(1)
    }))));
    assert!(!host_failed::<()>(&Ok(Ok(()))));
    let panicked: Outcome = Err(Box::new("panic"));
    assert!(host_failed(&panicked));
}
