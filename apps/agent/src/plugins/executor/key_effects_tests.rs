//! Plugin API 1.15's key effects end to end inside the agent: the broker
//! decides with the grant, the executor resolves and checks the key, the
//! registry applies the plugin's limits, and the plugin's effects end with
//! its run, its invocation and its host. Times are injected.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use deckpilot_core::key_effects::KeyAnchor;
use deckpilot_core::{ExecutionId, LayoutId, PageId, TriggerKey, WorkflowId};
use deckpilot_device::{ControlId, DeviceId, DeviceModelId};
use deckpilot_plugin_abi::capability::{RunCause, RunContext, RunTrigger};
use deckpilot_plugin_abi::{CallErrorCode, CallResult, CapabilityRequest};
use deckpilot_plugin_broker::{Broker, Decision, PluginId};
use deckpilot_plugin_supervisor::CapabilityExecutor as _;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::super::{Executor, Opener, OwnVariables, Transport};
use super::{EffectContext, MAX_TRACKED_RUNS, PluginKeyEffects};
use crate::effects::{KeyEffectsHandle, SharedEffects};
use crate::plugins::variables::PublishedVariables;

const PLUGIN: &str = "acme.effects";

/// The agent's effects on a clock the test moves.
struct Agent {
    effects: SharedEffects,
    now: Arc<AtomicU64>,
    plugin_effects: Arc<PluginKeyEffects>,
    _commands: tokio::sync::mpsc::UnboundedReceiver<crate::service::Command>,
}

impl Agent {
    fn new() -> Self {
        let now = Arc::new(AtomicU64::new(1_000));
        let clock = {
            let now = now.clone();
            Arc::new(move || Duration::from_millis(now.load(Ordering::SeqCst)))
        };
        let effects = SharedEffects::new(clock);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = KeyEffectsHandle::new(effects.clone(), tx);
        Self {
            plugin_effects: PluginKeyEffects::new(handle),
            effects,
            now,
            _commands: rx,
        }
    }

    fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn on(&self, anchor: &KeyAnchor) -> usize {
        self.effects.lock().registry.on(anchor).len()
    }

    fn total(&self) -> usize {
        self.plugin_effects.handle().len()
    }
}

fn device(serial: &str) -> DeviceId {
    DeviceId {
        model: DeviceModelId::new("elgato-stream-deck-mk2"),
        serial: serial.into(),
    }
}

/// A key press on device `A`, key 0 of one layout and page.
struct Press {
    layout: LayoutId,
    page: PageId,
}

impl Press {
    fn new() -> Self {
        Self {
            layout: LayoutId::new(),
            page: PageId::new(),
        }
    }

    fn key(&self, index: u16) -> KeyAnchor {
        KeyAnchor {
            device: device("A"),
            layout: self.layout,
            page: self.page,
            control: ControlId::Key { index },
        }
    }

    /// The id a workflow hands the plugin (`workflow.trigger.key.id`).
    fn id_of(anchor: &KeyAnchor) -> String {
        TriggerKey {
            device: anchor.device.clone(),
            control: anchor.control,
            profile: deckpilot_core::ProfileId::new(),
            layout: anchor.layout,
            page: anchor.page,
            gesture: None,
        }
        .key_id()
    }

    fn context(&self, execution: Option<ExecutionId>) -> EffectContext {
        EffectContext {
            trigger: Some(self.key(0)),
            execution,
            workflow: execution.map(|_| WorkflowId::new()),
            invocation: None,
        }
    }
}

struct Plugin {
    broker: Broker,
    id: PluginId,
}

impl Plugin {
    fn granted(permissions: &str) -> Self {
        Self::named(PLUGIN, permissions)
    }

    fn named(id: &str, permissions: &str) -> Self {
        let broker = Broker::new(
            Arc::new(deckpilot_plugin_broker::MemoryAudit::new(1000)),
            Arc::new(deckpilot_plugin_broker::ManualClock::default()),
            deckpilot_plugin_broker::RateLimits::default(),
        );
        let id = PluginId::new(id).unwrap();
        broker
            .set_grants(
                &id,
                &deckpilot_plugin_broker::ApprovedPermissions::from_json(permissions).unwrap(),
            )
            .unwrap();
        Self { broker, id }
    }

    fn scope(scope: &str) -> Self {
        Self::granted(&format!(r#"[{{"kind":"keyEffects","scope":"{scope}"}}]"#))
    }

    /// An invocation queued on the lane: attached, not started.
    fn queued(&self, agent: &Agent, context: EffectContext) -> Executor {
        self.bare().with_key_effects(
            Some(agent.plugin_effects.clone()),
            self.id.as_str(),
            context,
        )
    }

    /// An invocation the lane started (`start_key_effects`).
    fn executor(&self, agent: Option<&Agent>, context: EffectContext) -> Executor {
        match agent {
            Some(agent) => {
                let mut executor = self.queued(agent, context);
                executor.start_key_effects();
                executor
            }
            None => self.bare(),
        }
    }

    fn bare(&self) -> Executor {
        let (events, _) = broadcast::channel(4);
        Executor::new(
            self.broker.clone(),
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
    }

    /// What the supervisor does with one call.
    fn call(&self, executor: &mut Executor, request: Value) -> CallResult {
        let request: CapabilityRequest = serde_json::from_value(request).unwrap();
        request.validate().unwrap();
        let session = self.broker.session(self.id.clone());
        match session.authorize_in(&request, executor.run_context()) {
            Decision::Allow(allowed) => executor.execute(&self.id, &allowed),
            Decision::Deny(reason) => {
                CallResult::error(reason.call_error_code(), reason.to_string())
            }
        }
    }
}

fn pulse() -> Value {
    json!({"type": "pulse", "color": "#facc15", "minOpacity": 18, "maxOpacity": 100,
           "cycleMs": 1400, "thickness": 4, "radius": 8})
}

fn flash() -> Value {
    json!({"type": "flash", "color": "#22c55e", "count": 5, "onMs": 120, "offMs": 120,
           "thickness": 6, "radius": 8})
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the tests build both inline, as `json!` values"
)]
fn set(target: Value, effect: Value) -> Value {
    json!({"op": "keyEffect.set", "args": {"target": target, "effect": effect}})
}

fn instance(result: &CallResult) -> String {
    match result {
        CallResult::Ok(value) => value["instance"].as_str().unwrap().to_owned(),
        CallResult::Error(e) => panic!("refused: {e:?}"),
    }
}

/// The error code and the stable code at the start of the message.
fn refusal(result: &CallResult) -> (CallErrorCode, String) {
    match result {
        CallResult::Error(e) => (
            e.code,
            e.message.split(':').next().unwrap_or_default().to_owned(),
        ),
        CallResult::Ok(value) => panic!("allowed: {value}"),
    }
}

#[test]
fn the_trigger_key_is_reached_without_naming_it() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("trigger");
    let mut executor = plugin.executor(Some(&agent), press.context(None));
    let result = plugin.call(&mut executor, set(json!("trigger"), pulse()));
    assert!(instance(&result).starts_with("fx-"));
    assert_eq!(agent.on(&press.key(0)), 1);
    // The trigger's own id is the trigger, under `trigger` too.
    let own = Press::id_of(&press.key(0));
    let result = plugin.call(&mut executor, set(json!({"key": own}), flash()));
    // `key` needs `layout` at least: the broker refuses it before the key
    // is looked at.
    assert_eq!(
        refusal(&result),
        (
            CallErrorCode::NotPermitted,
            "effect-target-not-permitted".into()
        )
    );
}

#[test]
fn keys_outside_the_scope_are_refused() {
    let agent = Agent::new();
    let press = Press::new();
    let other_page = KeyAnchor {
        page: PageId::new(),
        ..press.key(4)
    };
    let other_layout = KeyAnchor {
        layout: LayoutId::new(),
        ..press.key(4)
    };
    let other_device = KeyAnchor {
        device: device("B"),
        ..press.key(0)
    };

    // `trigger`: nothing but the key that started the run.
    let trigger = Plugin::scope("trigger");
    let mut executor = trigger.executor(Some(&agent), press.context(None));
    for target in [
        json!({"layoutKey": 1}),
        json!({"key": Press::id_of(&press.key(1))}),
        json!({"key": Press::id_of(&other_device)}),
    ] {
        let result = trigger.call(&mut executor, set(target.clone(), flash()));
        assert_eq!(
            refusal(&result),
            (
                CallErrorCode::NotPermitted,
                "effect-target-not-permitted".into()
            ),
            "{target}"
        );
    }

    // `layout`: the trigger's device and layout, any page of it; never
    // another layout or another device.
    let layout = Plugin::scope("layout");
    let mut executor = layout.executor(Some(&agent), press.context(None));
    instance(&layout.call(&mut executor, set(json!({"layoutKey": 3}), flash())));
    instance(&layout.call(
        &mut executor,
        set(json!({"key": Press::id_of(&other_page)}), flash()),
    ));
    assert_eq!(agent.on(&press.key(3)), 1);
    assert_eq!(agent.on(&other_page), 1);
    for anchor in [&other_layout, &other_device] {
        let result = layout.call(
            &mut executor,
            set(json!({"key": Press::id_of(anchor)}), flash()),
        );
        assert_eq!(
            refusal(&result),
            (
                CallErrorCode::NotPermitted,
                "effect-target-not-permitted".into()
            ),
        );
        assert_eq!(agent.on(anchor), 0, "nothing reached the key");
    }

    // `devices`: any key, by its id.
    let devices = Plugin::scope("devices");
    let mut executor = devices.executor(Some(&agent), press.context(None));
    instance(&devices.call(
        &mut executor,
        set(json!({"key": Press::id_of(&other_device)}), flash()),
    ));
    assert_eq!(agent.on(&other_device), 1);
    // An id that names no key is refused as invalid, never guessed.
    let result = devices.call(&mut executor, set(json!({"key": "dk1:nonsense"}), flash()));
    assert_eq!(
        refusal(&result),
        (CallErrorCode::BadRequest, "effect-invalid".into())
    );
}

#[test]
fn a_run_no_key_started_has_no_trigger_key() {
    let agent = Agent::new();
    let plugin = Plugin::scope("layout");
    let context = EffectContext {
        trigger: None,
        execution: Some(ExecutionId::new()),
        workflow: Some(WorkflowId::new()),
        invocation: None,
    };
    let mut executor = plugin
        .executor(Some(&agent), context)
        .with_run(RunContext::workflow(RunCause::Schedule, None));
    for target in [json!("trigger"), json!({"layoutKey": 2})] {
        let result = plugin.call(&mut executor, set(target, pulse()));
        assert_eq!(
            refusal(&result),
            (CallErrorCode::Failed, "no-trigger-key".into())
        );
    }
    // Under `layout`, a key id cannot be checked against a trigger it does
    // not have: refused, never let through.
    let any = Press::new();
    let result = plugin.call(
        &mut executor,
        set(json!({"key": Press::id_of(&any.key(0))}), pulse()),
    );
    assert_eq!(
        refusal(&result),
        (
            CallErrorCode::NotPermitted,
            "effect-target-not-permitted".into()
        )
    );
    assert_eq!(agent.total(), 0);
}

#[test]
fn flooding_is_bounded_by_rate_and_count() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("layout");
    let mut executor = plugin.executor(Some(&agent), press.context(None));

    // A burst at one instant: the burst passes, the rest is refused.
    let results: Vec<CallResult> = (0..100)
        .map(|_| plugin.call(&mut executor, set(json!("trigger"), pulse())))
        .collect();
    let allowed = results
        .iter()
        .filter(|r| matches!(r, CallResult::Ok(_)))
        .count();
    assert_eq!(allowed, 10, "the burst");
    assert!(
        results
            .iter()
            .skip(10)
            .all(|r| refusal(r) == (CallErrorCode::Throttled, "effect-rate".into()))
    );
    // Every one replaced the one before: the key holds one effect.
    assert_eq!(agent.on(&press.key(0)), 1);

    // Spread out, on many keys: at most 8 at once for the plugin.
    let mut held = 0;
    for index in 1..40 {
        agent.advance(1_000);
        let result = plugin.call(&mut executor, set(json!({"layoutKey": index}), pulse()));
        match result {
            CallResult::Ok(_) => held += 1,
            ref refused_one @ CallResult::Error(_) => assert_eq!(
                refusal(refused_one),
                (CallErrorCode::Failed, "effect-limit".into())
            ),
        }
    }
    assert_eq!(
        held + 1,
        8,
        "the plugin's cap, the trigger's effect included"
    );
    assert_eq!(agent.total(), 8);
}

#[test]
fn every_effect_ends_when_the_plugin_stops() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("layout");
    let run = Some(ExecutionId::new());
    let mut executor = plugin.executor(Some(&agent), press.context(run));
    instance(&plugin.call(&mut executor, set(json!("trigger"), pulse())));
    instance(&plugin.call(
        &mut executor,
        json!({"op": "keyEffect.set", "args": {"target": {"layoutKey": 2}, "effect": pulse(),
               "persistentTimeoutMs": 600_000}}),
    ));
    instance(&plugin.call(&mut executor, set(json!({"layoutKey": 3}), flash())));
    // Another plugin's effect on the same device stays.
    let other = Plugin::named("acme.other", r#"[{"kind":"keyEffects","scope":"layout"}]"#);
    let mut theirs = other.executor(Some(&agent), press.context(run));
    instance(&other.call(&mut theirs, set(json!({"layoutKey": 5}), pulse())));
    assert_eq!(agent.total(), 4);

    // A crash, a disable, an update, an uninstall: `stop_host`.
    agent.plugin_effects.plugin_stopped(plugin.id.as_str());
    assert_eq!(agent.total(), 1, "persistent and completion effects too");
    assert_eq!(agent.on(&press.key(5)), 1);
    // A late call of the stopped invocation sets nothing at all, not even
    // an effect that would outlive it: its owner was ended.
    for late in [
        set(json!("trigger"), pulse()),
        set(json!("trigger"), flash()),
        json!({"op": "keyEffect.set", "args": {"target": "trigger", "effect": pulse(),
               "persistentTimeoutMs": 3_600_000}}),
    ] {
        let result = plugin.call(&mut executor, late);
        assert_eq!(
            refusal(&result),
            (CallErrorCode::Failed, "effect-owner-ended".into())
        );
    }
    assert_eq!(agent.total(), 1);
}

/// Two quick presses of the same plugin key action: the second waits on
/// the lane while the first runs. Each has its own owner, begun when it
/// starts, so the first one's end never refuses the second.
#[test]
fn two_quick_presses_each_show_their_effect() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("trigger");
    let mut first = plugin.queued(&agent, press.context(None));
    let mut second = plugin.queued(&agent, press.context(None));
    assert_eq!(
        agent.effects.lock().registry.owners(),
        0,
        "nothing registered while queued"
    );

    first.start_key_effects();
    instance(&plugin.call(&mut first, set(json!("trigger"), pulse())));
    instance(&plugin.call(&mut first, set(json!("trigger"), flash())));
    drop(first);
    assert_eq!(
        agent.on(&press.key(0)),
        1,
        "the first press's flash runs out"
    );

    second.start_key_effects();
    agent.advance(1_000);
    instance(&plugin.call(&mut second, set(json!("trigger"), pulse())));
    instance(&plugin.call(&mut second, set(json!("trigger"), flash())));
    assert_eq!(agent.on(&press.key(0)), 2, "both presses' flashes");
    // Its scoped pulse ended when the flash replaced it, and the second's
    // end (dropping its executor) leaves the flashes to run out.
    drop(second);
    assert_eq!(agent.on(&press.key(0)), 2);
}

/// One crash of the plugin's host (a trap, a timeout) ends every effect
/// of the plugin, as a stop does; another plugin's stay.
#[test]
fn a_crash_ends_every_effect_of_the_plugin() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("layout");
    let run = Some(ExecutionId::new());
    let mut earlier = plugin.executor(Some(&agent), press.context(run));
    instance(&plugin.call(
        &mut earlier,
        json!({"op": "keyEffect.set", "args": {"target": {"layoutKey": 1}, "effect": pulse(),
               "persistentTimeoutMs": 600_000}}),
    ));
    let other = Plugin::named("acme.other", r#"[{"kind":"keyEffects","scope":"layout"}]"#);
    let mut theirs = other.executor(Some(&agent), press.context(run));
    instance(&other.call(&mut theirs, set(json!({"layoutKey": 5}), pulse())));
    let mut crashing = plugin.executor(Some(&agent), press.context(None));
    instance(&plugin.call(&mut crashing, set(json!("trigger"), flash())));
    assert_eq!(agent.total(), 3);
    // What the lane does when the host failed.
    crashing.key_effects_host_failed();
    assert_eq!(agent.total(), 1);
    assert_eq!(agent.on(&press.key(5)), 1);
}

#[test]
fn a_runs_effects_end_with_the_run() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("layout");
    let run = ExecutionId::new();

    // Set Running, in one node.
    let mut first = plugin.executor(Some(&agent), press.context(Some(run)));
    instance(&plugin.call(&mut first, set(json!("trigger"), pulse())));
    drop(first);
    assert_eq!(agent.on(&press.key(0)), 1, "the pulse outlives its node");

    // A later node of the same run: its completion ends the run's own
    // activity on the key, and a persistent status stays.
    let mut second = plugin.executor(Some(&agent), press.context(Some(run)));
    instance(&plugin.call(&mut second, set(json!("trigger"), flash())));
    instance(&plugin.call(
        &mut second,
        json!({"op": "keyEffect.set", "args": {"target": {"layoutKey": 1}, "effect": pulse(),
               "layer": "status", "persistentTimeoutMs": 60_000}}),
    ));
    instance(&plugin.call(&mut second, set(json!({"layoutKey": 2}), pulse())));
    assert_eq!(agent.on(&press.key(0)), 1, "the flash replaced the pulse");

    agent.plugin_effects.run_ended(run);
    assert_eq!(agent.on(&press.key(2)), 0, "the run's scoped pulse ended");
    assert_eq!(agent.on(&press.key(1)), 1, "persistent until its timeout");
    assert_eq!(agent.on(&press.key(0)), 1, "the flash runs out by itself");

    // A key's direct action: the invocation is the whole life.
    let mut direct = plugin.executor(Some(&agent), press.context(None));
    agent.advance(5_000);
    instance(&plugin.call(&mut direct, set(json!({"layoutKey": 4}), pulse())));
    assert_eq!(agent.on(&press.key(4)), 1);
    // However it ended: the executor is dropped.
    drop(direct);
    assert_eq!(agent.on(&press.key(4)), 0);
}

#[test]
fn run_owners_are_remembered_within_a_bound() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("trigger");
    let first = ExecutionId::new();
    let mut executor = plugin.executor(Some(&agent), press.context(Some(first)));
    instance(&plugin.call(&mut executor, set(json!("trigger"), pulse())));
    for _ in 0..MAX_TRACKED_RUNS {
        agent
            .plugin_effects
            .begin(plugin.id.as_str(), &press.context(Some(ExecutionId::new())));
    }
    // The oldest run's plugin effects ended when it was forgotten.
    assert_eq!(agent.on(&press.key(0)), 0);
    assert_eq!(agent.plugin_effects.runs().len(), MAX_TRACKED_RUNS);
}

#[test]
fn effects_are_checked_and_never_endless() {
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("trigger");
    let mut executor = plugin.executor(Some(&agent), press.context(None));
    let mut fast = pulse();
    fast["cycleMs"] = json!(10);
    let result = plugin.call(&mut executor, set(json!("trigger"), fast));
    assert_eq!(
        refusal(&result),
        (CallErrorCode::BadRequest, "effect-invalid".into())
    );
    let mut many = flash();
    many["count"] = json!(200);
    let result = plugin.call(&mut executor, set(json!("trigger"), many));
    assert_eq!(refusal(&result).1, "effect-invalid");

    // A pulse without its own end gets the plugins' bound.
    instance(&plugin.call(&mut executor, set(json!("trigger"), pulse())));
    let ends = {
        let state = agent.effects.lock();
        let now = state.now();
        state
            .registry
            .visible(&press.key(0).device, Some((press.layout, press.page)), now)
            .values()
            .flatten()
            .map(|effect| effect.ends)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ends,
        [Some(
            Duration::from_millis(1_000)
                + Duration::from_millis(u64::from(
                    deckpilot_plugin_abi::key_effects::MAX_PLUGIN_EFFECT_MS
                ))
        )]
    );
}

#[test]
fn a_plugin_clears_only_its_own() {
    let agent = Agent::new();
    let press = Press::new();
    let run = Some(ExecutionId::new());
    let mine = Plugin::scope("layout");
    let theirs = Plugin::named("acme.other", r#"[{"kind":"keyEffects","scope":"layout"}]"#);
    let mut my_executor = mine.executor(Some(&agent), press.context(run));
    let mut their_executor = theirs.executor(Some(&agent), press.context(run));
    let my_effect = instance(&mine.call(&mut my_executor, set(json!("trigger"), pulse())));
    let their_effect = instance(&theirs.call(&mut their_executor, set(json!("trigger"), pulse())));
    assert_eq!(agent.on(&press.key(0)), 2);

    let clear = |instance: &str| json!({"op": "keyEffect.clear", "args": {"instance": instance}});
    let result = mine.call(&mut my_executor, clear(&their_effect));
    assert_eq!(result, CallResult::Ok(json!({"cleared": 0})));
    let result = mine.call(
        &mut my_executor,
        json!({"op": "keyEffect.clear", "args": {"target": "trigger"}}),
    );
    assert_eq!(result, CallResult::Ok(json!({"cleared": 1})));
    assert_eq!(agent.on(&press.key(0)), 1);
    let result = theirs.call(&mut their_executor, clear(&their_effect));
    assert_eq!(result, CallResult::Ok(json!({"cleared": 1})));
    let _ = my_effect;
    // Clearing a key the scope does not reach is refused, not a no-op.
    let trigger_only = Plugin::scope("trigger");
    let mut executor = trigger_only.executor(Some(&agent), press.context(run));
    let result = trigger_only.call(
        &mut executor,
        json!({"op": "keyEffect.clear", "args": {"target": {"layoutKey": 2}}}),
    );
    assert_eq!(refusal(&result).1, "effect-target-not-permitted");
}

#[test]
fn without_the_grant_or_the_agent_nothing_happens() {
    let agent = Agent::new();
    let press = Press::new();
    // An older plugin that never asked: refused by the broker.
    let older = Plugin::granted(r#"[{"kind":"notifications"}]"#);
    let mut executor = older.executor(Some(&agent), press.context(None));
    let result = older.call(&mut executor, set(json!("trigger"), pulse()));
    assert_eq!(refusal(&result).0, CallErrorCode::NotPermitted);
    assert_eq!(agent.total(), 0);
    // Granted, but this agent has no key effects (no device runtime).
    let granted = Plugin::scope("trigger");
    let mut executor = granted.executor(None, press.context(None));
    let result = granted.call(&mut executor, set(json!("trigger"), pulse()));
    assert_eq!(
        refusal(&result),
        (CallErrorCode::Unavailable, "effects-unavailable".into())
    );
}

#[test]
fn the_key_id_is_read_and_nothing_else() {
    let press = Press::new();
    let anchor = press.key(7);
    let id = Press::id_of(&anchor);
    // One format: the registry writes the same text a workflow is handed.
    assert_eq!(anchor.key_ref().to_string(), id);
    assert_eq!(super::parse_key(&id), Some(anchor.clone()));
    // The unescaped `touch` form the registry once wrote (never released)
    // is not read.
    let zone = KeyAnchor {
        device: device("A/1"),
        control: ControlId::TouchZone { index: 1 },
        ..anchor.clone()
    };
    let unescaped = format!("dk1:{}/{}/{}/touch-1", zone.device, zone.layout, zone.page);
    assert_eq!(super::parse_key(&unescaped), None);
    assert_eq!(
        super::parse_key(&Press::id_of(&zone).replace("/touchZone-1", "/touch-1")),
        None
    );
    // The plugin ABI holds a key id to the length the core reads back.
    assert_eq!(
        deckpilot_plugin_abi::key_effects::MAX_KEY_ID,
        deckpilot_core::key_id::MAX_KEY_ID
    );
}

#[test]
fn the_agents_run_end_ends_the_runs_plugin_effects() {
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = {
        let now = now.clone();
        Arc::new(move || Duration::from_millis(now.load(Ordering::SeqCst)))
    };
    let effects = SharedEffects::new(clock);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let (events, _) = broadcast::channel(16);
    let plugin_effects =
        PluginKeyEffects::start(KeyEffectsHandle::new(effects.clone(), tx), &events);
    let press = Press::new();
    let run = ExecutionId::new();
    let plugin = Plugin::scope("trigger");
    let mut executor = plugin
        .executor(None, press.context(Some(run)))
        .with_key_effects(
            Some(plugin_effects.clone()),
            plugin.id.as_str(),
            press.context(Some(run)),
        );
    executor.start_key_effects();
    instance(&plugin.call(&mut executor, set(json!("trigger"), pulse())));
    assert_eq!(effects.lock().registry.len(), 1);

    let finished = |id: ExecutionId| {
        let summary: deckpilot_core::ExecutionSummary = serde_json::from_value(json!({
            "id": id, "workflow": WorkflowId::new(), "workflowName": "Build",
            "profile": deckpilot_core::ProfileId::new(), "trigger": "device",
            "state": "cancelled", "startedAt": 0, "totalNodes": 3, "completedNodes": 1,
        }))
        .unwrap();
        deckpilot_ipc::AgentEvent::ExecutionFinished { execution: summary }
    };
    // Another run's end changes nothing.
    events.send(finished(ExecutionId::new())).unwrap();
    events.send(finished(run)).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !effects.lock().registry.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the run's end was not seen"
        );
        std::thread::yield_now();
    }
}

/// Key ids, with device serials that need escaping, are checked against
/// the scope by the key they name.
#[test]
fn key_ids_are_checked_against_the_scope() {
    for serial in ["A/1", "B%2F", "C%25/x%", "D#ż/🎛"] {
        let agent = Agent::new();
        let press = Press::new();
        let trigger = KeyAnchor {
            device: device(serial),
            ..press.key(0)
        };
        let context = EffectContext {
            trigger: Some(trigger.clone()),
            ..press.context(None)
        };
        let same_layout = KeyAnchor {
            page: PageId::new(),
            control: ControlId::Key { index: 6 },
            ..trigger.clone()
        };
        let other_layout = KeyAnchor {
            layout: LayoutId::new(),
            ..trigger.clone()
        };
        let other_device = KeyAnchor {
            device: device(&format!("{serial}-2")),
            ..trigger.clone()
        };
        let layout = Plugin::scope("layout");
        let mut executor = layout.executor(Some(&agent), context.clone());
        for (anchor, allowed) in [
            (&same_layout, true),
            (&other_layout, false),
            (&other_device, false),
        ] {
            {
                let id = Press::id_of(anchor);
                assert_eq!(super::parse_key(&id).as_ref(), Some(anchor), "{id}");
                agent.advance(1_000);
                let result = layout.call(&mut executor, set(json!({"key": id}), flash()));
                if allowed {
                    instance(&result);
                } else {
                    assert_eq!(
                        refusal(&result),
                        (
                            CallErrorCode::NotPermitted,
                            "effect-target-not-permitted".into()
                        ),
                        "{serial} {id}"
                    );
                }
            }
        }
        assert_eq!(agent.on(&same_layout), 1, "{serial}");
        assert_eq!(
            agent.on(&other_layout) + agent.on(&other_device),
            0,
            "{serial}"
        );
        // Under `trigger`, the executor (behind the broker) reaches only the
        // trigger key.
        {
            let id = Press::id_of(&trigger);
            assert_eq!(
                super::resolve(
                    &deckpilot_plugin_abi::key_effects::EffectTarget::Key(id),
                    Some(&trigger),
                    deckpilot_plugin_abi::key_effects::KeyEffectsScope::Trigger,
                ),
                Err(deckpilot_core::key_effects::EffectRefusal::TargetNotPermitted),
                "the broker requires `layout` for a key id"
            );
        }
        assert_eq!(
            super::resolve(
                &deckpilot_plugin_abi::key_effects::EffectTarget::Trigger,
                Some(&trigger),
                deckpilot_plugin_abi::key_effects::KeyEffectsScope::Trigger,
            ),
            Ok(trigger.clone())
        );
    }
}

/// Regression (#647): two keys whose serials differ only by `/` against a
/// literal `%2F` have two ids, and each id reads back as its own key only.
/// The text that once named the `%2F` device in the registry's unescaped
/// form is now only the id of the `/` device: under `layout`, on the
/// `%2F` device, it is refused as another device's key.
#[test]
fn a_key_id_is_never_two_keys() {
    let agent = Agent::new();
    let press = Press::new();
    let trigger = KeyAnchor {
        device: device("B%2F"),
        ..press.key(0)
    };
    let same_device = KeyAnchor {
        control: ControlId::Key { index: 3 },
        ..trigger.clone()
    };
    let slash_device = KeyAnchor {
        device: device("B/"),
        ..same_device.clone()
    };
    let (own_id, slash_id) = (Press::id_of(&same_device), Press::id_of(&slash_device));
    assert_ne!(own_id, slash_id);
    assert!(own_id.contains("#B%252F/"), "{own_id}");
    assert!(slash_id.contains("#B%2F/"), "{slash_id}");
    assert_eq!(super::parse_key(&own_id), Some(same_device.clone()));
    assert_eq!(super::parse_key(&slash_id), Some(slash_device));
    // The former registry spelling of `same_device` is `slash_id`'s text.
    let registry_form = format!(
        "dk1:{}/{}/{}/key-3",
        same_device.device, same_device.layout, same_device.page
    );
    assert_eq!(registry_form, slash_id);
    let layout = Plugin::scope("layout");
    let mut executor = layout.executor(
        Some(&agent),
        EffectContext {
            trigger: Some(trigger),
            ..press.context(None)
        },
    );
    let result = layout.call(&mut executor, set(json!({"key": registry_form}), flash()));
    assert_eq!(
        refusal(&result),
        (
            CallErrorCode::NotPermitted,
            "effect-target-not-permitted".into()
        )
    );
    assert_eq!(agent.total(), 0);
    // Its own id is allowed: it is on the trigger's device and layout.
    agent.advance(1_000);
    instance(&layout.call(&mut executor, set(json!({"key": own_id}), flash())));
    assert_eq!(agent.on(&same_device), 1);
}

/// The agent's own check of `persistentTimeoutMs` (behind the ABI's, which
/// a request reaching the executor has passed): one out of 1 s to 1 h is
/// refused, never clamped.
#[test]
fn an_out_of_range_persistent_timeout_is_refused_by_the_agent() {
    use deckpilot_plugin_abi::key_effects::{
        Effect, EffectTarget, KeyEffectSet, KeyEffectsScope, MAX_PLUGIN_EFFECT_MS,
        MIN_PERSISTENT_TIMEOUT_MS,
    };
    let agent = Agent::new();
    let press = Press::new();
    let plugin = Plugin::scope("trigger");
    let mut executor = plugin.executor(Some(&agent), press.context(None));
    let effect: Effect = serde_json::from_value(pulse()).unwrap();
    let set = |timeout: u32| deckpilot_plugin_broker::Allowed::KeyEffectSet {
        request: KeyEffectSet {
            target: EffectTarget::Trigger,
            effect: effect.clone(),
            layer: None,
            persistent_timeout_ms: Some(timeout),
        },
        scope: KeyEffectsScope::Trigger,
    };
    for timeout in [
        0,
        MIN_PERSISTENT_TIMEOUT_MS - 1,
        MAX_PLUGIN_EFFECT_MS + 1,
        u32::MAX,
    ] {
        let result = executor.execute(&plugin.id, &set(timeout));
        assert_eq!(
            refusal(&result),
            (CallErrorCode::BadRequest, "effect-invalid".into()),
            "{timeout}"
        );
    }
    assert_eq!(agent.total(), 0);
    for timeout in [MIN_PERSISTENT_TIMEOUT_MS, MAX_PLUGIN_EFFECT_MS] {
        agent.advance(1_000);
        instance(&executor.execute(&plugin.id, &set(timeout)));
    }
}
