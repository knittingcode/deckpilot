//! The lane's part in plugin key effects (plugin API 1.15): it begins an
//! invocation's owner when it starts it, the invocation's end ends it, and
//! a host that failed ends every effect of the plugin. Driven through the
//! real lane and supervisor with a scripted stand-in host that speaks the
//! host protocol (no wasm guest), so a lane that stopped making these calls
//! fails here.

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

/// A host that reports a full sandbox, loads anything, and answers each
/// invocation by asking for `keyEffect.set` with the arguments in argv[2]
/// (JSON). It answers with the effect's id; with `crash` in argv[1] it
/// exits instead, as a trapping guest's host does.
const FAKE_HOST: &str = r#"
import json, struct, sys
mode, args = sys.argv[1], json.loads(sys.argv[2])
def read():
    head = sys.stdin.buffer.read(4)
    if len(head) < 4:
        sys.exit(0)
    return json.loads(sys.stdin.buffer.read(struct.unpack(">I", head)[0]))
def write(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(struct.pack(">I", len(body)) + body)
    sys.stdout.buffer.flush()
write({"type": "ready", "protocol": 1, "hostVersion": "fake", "engine": "none",
       "sandbox": {"mechanism": "fake", "enforcement": "full", "notes": []}})
while True:
    message = read()
    if message["type"] == "load":
        write({"type": "loaded", "abiVersion": 1})
    elif message["type"] == "invoke":
        invocation = message["invocationId"]
        write({"type": "call", "invocationId": invocation, "callId": 1,
               "request": {"op": "keyEffect.set", "args": args}})
        reply = read()
        if mode == "crash":
            sys.exit(9)
        answer = reply["result"].get("ok", {}).get("instance") or json.dumps(reply["result"])
        write({"type": "result", "invocationId": invocation,
               "outcome": {"status": "ok", "message": answer}})
    else:
        sys.exit(0)
"#;

struct Agent {
    effects: SharedEffects,
    plugin_effects: Arc<PluginKeyEffects>,
    _commands: tokio::sync::mpsc::UnboundedReceiver<crate::service::Command>,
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
            _commands: rx,
        }
    }

    fn effects(&self) -> usize {
        self.effects.lock().registry.len()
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
/// stand-in in `mode`, asking for `args`.
fn lane(mode: &str, args: &serde_json::Value) -> (Lane, Broker) {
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
    let command = HostCommand::new(python().expect("a Python interpreter"))
        .arg("-c")
        .arg(FAKE_HOST)
        .arg(mode)
        .arg(args.to_string());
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

/// Whether the stand-in host can run. Without Python a local run skips
/// these tests (saying so); in CI (`CI` set) it fails instead, so the lane's
/// wiring is never left untested unnoticed.
fn have_python() -> bool {
    if python().is_some() {
        return true;
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "no Python (python3 or python) for the stand-in host in CI"
    );
    eprintln!("skipped: no Python for the stand-in host");
    false
}

/// The stand-in host's interpreter: `python3` (Linux, macOS) or `python`
/// (Windows runners).
fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|name| {
        std::process::Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

fn pulse() -> serde_json::Value {
    serde_json::json!({"type": "pulse", "color": "#facc15", "minOpacity": 18, "maxOpacity": 100,
                       "cycleMs": 1400, "thickness": 4, "radius": 8})
}

/// The owner begins when the lane starts the invocation (nothing while it
/// is queued), the effect is set under it, and it ends when the invocation
/// finishes: the scoped pulse is gone.
#[test]
fn the_lane_begins_and_ends_an_invocations_owner() {
    if !have_python() {
        return;
    }
    let agent = Agent::new();
    let (lane, broker) = lane("answer", &serde_json::json!({"effect": pulse()}));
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
    if !have_python() {
        return;
    }
    let agent = Agent::new();
    let args = serde_json::json!({"effect": pulse(), "persistentTimeoutMs": 3_600_000});
    let (lane, broker) = lane("crash", &args);
    let (job, answer) = job(&broker, &agent);
    lane.submit(job);
    let result = answer.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(result, Err(LaneError::Supervisor(_))),
        "{result:?}"
    );
    assert_eq!(
        agent.owners(),
        1,
        "the effect was set under the begun owner"
    );
    agent.settle(0);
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
