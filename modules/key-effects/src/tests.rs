//! Set and Clear Key Effect through the engine, against the real (pure)
//! effect registry with a clock the test moves: targets, ownership,
//! lifetimes and refusals.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use deckpilot_core::key_effects::{
    CANCELLED_GREY, EffectLimits, EffectRegistry, FAILURE_RED, RUNNING_YELLOW, SUCCESS_GREEN,
    anchor_of, drawn,
};
use deckpilot_core::resolution::Invocation;
use deckpilot_core::{
    ActionInstanceId, ActiveProjectContext, Engine, LayoutId, MachineConfig, ModuleRegistry, Os,
    PageId, Profile, ProfileId, RunOrigin, TriggerContext, TriggerKey, TriggerType, WorkflowId,
};
use deckpilot_device::{DeviceId, DeviceModelId};

use super::*;

/// The registry the agent keeps, timed by a clock the test moves.
#[derive(Default)]
struct Effects {
    registry: Mutex<EffectRegistry>,
    now: Mutex<Duration>,
}

impl Effects {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            registry: Mutex::new(EffectRegistry::new(EffectLimits::default())),
            now: Mutex::new(Duration::ZERO),
        })
    }

    fn now(&self) -> Duration {
        *self.now.lock().unwrap()
    }

    fn advance(&self, ms: u64) {
        *self.now.lock().unwrap() += Duration::from_millis(ms);
    }

    /// The colour drawn on `anchor` now, if any.
    fn shown(&self, anchor: &KeyAnchor) -> Option<Rgb> {
        let registry = self.registry.lock().unwrap();
        let now = self.now();
        let keys = registry.visible(&anchor.device, Some((anchor.layout, anchor.page)), now);
        let effects = keys.get(&anchor.control)?;
        drawn(effects, now).map(|(_, overlay)| overlay.color)
    }

    fn on(&self, anchor: &KeyAnchor) -> usize {
        self.registry.lock().unwrap().on(anchor).len()
    }
}

impl KeyEffects for Effects {
    fn begin(&self, owner: &EffectOwner, workflow: Option<WorkflowId>) {
        self.registry.lock().unwrap().begin(owner, workflow);
    }

    fn set(&self, request: EffectRequest) -> Result<EffectInstanceId, EffectRefusal> {
        let now = self.now();
        // As the agent: the sink knows no run, so targets come resolved.
        self.registry
            .lock()
            .unwrap()
            .set(request, None, now)
            .map(|(id, _)| id)
    }

    fn clear(
        &self,
        owner: &EffectOwner,
        target: Option<EffectTarget>,
        scope: ClearScope,
    ) -> Result<u32, EffectRefusal> {
        let now = self.now();
        self.registry
            .lock()
            .unwrap()
            .clear(owner, target.as_ref(), None, scope, now)
            .map(|(n, _)| n)
    }

    fn end(&self, owner: &EffectOwner) {
        let now = self.now();
        self.registry.lock().unwrap().end(owner, now);
    }
}

fn pressed(index: u16) -> TriggerKey {
    TriggerKey {
        device: DeviceId {
            model: DeviceModelId::new("elgato-mk2"),
            serial: "FX-1".into(),
        },
        control: ControlId::Key { index },
        profile: ProfileId::new(),
        layout: LayoutId::new(),
        page: PageId::new(),
        gesture: None,
    }
}

struct Setup {
    engine: Engine,
    effects: Arc<Effects>,
    profile: Profile,
    machine: MachineConfig,
}

impl Setup {
    fn new() -> Self {
        let mut modules = ModuleRegistry::new(Os::Linux);
        modules.register(Box::new(KeyEffectsModule::new())).unwrap();
        let effects = Effects::new();
        Self {
            engine: Engine::new(modules.action_registry())
                .with_key_effects(effects.clone() as Arc<dyn KeyEffects>),
            effects,
            profile: Profile::new("Work"),
            machine: MachineConfig::new(Os::Linux),
        }
    }

    #[allow(clippy::needless_pass_by_value)] // Built in place by every caller.
    fn action(&mut self, kind: &ActionTypeId, parameters: ActionParameters) -> ActionInstanceId {
        let instance = self
            .engine
            .registry()
            .create_instance("fx", kind.clone(), &parameters)
            .unwrap();
        let id = instance.id;
        self.profile.actions.push(instance);
        id
    }

    fn run(&self, action: ActionInstanceId, invocation: &Invocation) -> ActionResult {
        let mut context = ActiveProjectContext::new(&self.profile);
        self.engine
            .run_action_from(
                &self.profile,
                &self.machine,
                &mut context,
                action,
                invocation,
            )
            .unwrap()
    }
}

/// A workflow run `key` started.
fn run_of(key: Option<&TriggerKey>) -> Invocation {
    let trigger = match key {
        Some(key) => TriggerContext::from_key(RunOrigin::Key, key.clone()),
        None => TriggerContext::without_key(TriggerType::Schedule),
    };
    Invocation::default()
        .with_workflow(WorkflowId::new())
        .with_execution(Some(ExecutionId::new()))
        .with_trigger(Some(trigger))
}

fn state(state: &str) -> ActionParameters {
    ActionParameters::new().with(params::STATE, ParameterValue::Choice(state.into()))
}

#[test]
fn set_shows_the_profile_s_state_on_the_trigger_key_until_the_run_ends() {
    let mut s = Setup::new();
    let set = s.action(&set_id(), state("running"));
    let key = pressed(3);
    let run = run_of(Some(&key));
    let result = s.run(set, &run);
    assert!(result.is_success(), "{result:?}");
    assert!(result.data["instance"].starts_with("fx-"));
    let anchor = anchor_of(&key);
    assert_eq!(s.effects.shown(&anchor), Some(RUNNING_YELLOW));

    // The run ends: its running effect stops; the key is its own again.
    s.effects
        .end(&EffectOwner::Execution(run.execution.unwrap()));
    assert_eq!(s.effects.on(&anchor), 0);
}

#[test]
fn a_result_replaces_the_run_s_running_effect_and_ends_by_itself() {
    let mut s = Setup::new();
    let running = s.action(&set_id(), state("running"));
    let failed = s.action(&set_id(), state("failed"));
    let key = pressed(1);
    let anchor = anchor_of(&key);
    let run = run_of(Some(&key));
    assert!(s.run(running, &run).is_success());
    assert!(s.run(failed, &run).is_success());
    // The flash replaced the pulse (the same owner's): one effect.
    assert_eq!(s.effects.on(&anchor), 1);
    assert_eq!(s.effects.shown(&anchor), Some(FAILURE_RED));
    // The run ends: the flash runs out its own time (5 × 240 ms).
    s.effects
        .end(&EffectOwner::Execution(run.execution.unwrap()));
    s.effects.advance(1_000);
    assert_eq!(s.effects.on(&anchor), 1);
    s.effects.advance(300);
    assert_eq!(s.effects.shown(&anchor), None);
}

#[test]
fn without_a_trigger_key_set_fails_and_never_picks_a_key() {
    let mut s = Setup::new();
    let set = s.action(&set_id(), state("running"));
    let next = s.action(
        &set_id(),
        state("running")
            .with(params::TARGET, ParameterValue::Choice("layoutKey".into()))
            .with(params::KEY_INDEX, ParameterValue::Integer(2)),
    );
    for action in [set, next] {
        let result = s.run(action, &run_of(None));
        assert!(!result.is_success());
        assert_eq!(result.code.as_deref(), Some("no-trigger-key"), "{result:?}");
        assert!(s.effects.registry.lock().unwrap().is_empty());
    }
}

#[test]
fn other_keys_are_named_by_number_or_by_id() {
    let mut s = Setup::new();
    let key = pressed(1);
    let other = pressed(9);
    let by_number = s.action(
        &set_id(),
        state("succeeded")
            .with(params::TARGET, ParameterValue::Choice("layoutKey".into()))
            .with(params::KEY_INDEX, ParameterValue::Integer(4)),
    );
    let by_id = s.action(
        &set_id(),
        state("cancelled")
            .with(params::TARGET, ParameterValue::Choice("key".into()))
            .with(params::KEY, ParameterValue::Text(other.key_id())),
    );
    let run = run_of(Some(&key));
    assert!(s.run(by_number, &run).is_success());
    assert!(s.run(by_id, &run).is_success());
    let fourth = KeyAnchor {
        control: ControlId::Key { index: 4 },
        ..anchor_of(&key)
    };
    assert_eq!(s.effects.shown(&fourth), Some(SUCCESS_GREEN));
    assert_eq!(s.effects.shown(&anchor_of(&other)), Some(CANCELLED_GREY));
    assert_eq!(
        s.effects.on(&anchor_of(&key)),
        0,
        "the trigger key is untouched"
    );
}

#[test]
fn concurrent_runs_on_one_key_own_their_effects() {
    let mut s = Setup::new();
    let running = s.action(&set_id(), state("running"));
    let succeeded = s.action(&set_id(), state("succeeded"));
    let clear = s.action(&clear_id(), ActionParameters::new());
    let key = pressed(0);
    let anchor = anchor_of(&key);
    let older = run_of(Some(&key));
    let newer = run_of(Some(&key));
    for run in [&older, &newer] {
        s.effects.begin(
            &EffectOwner::Execution(run.execution.unwrap()),
            run.workflow,
        );
    }
    assert!(s.run(running, &older).is_success());
    assert!(s.run(running, &newer).is_success());
    assert_eq!(s.effects.on(&anchor), 2);

    // The older run finishes: its flash shows over the newer run's pulse,
    // and never stops it.
    assert!(s.run(succeeded, &older).is_success());
    assert_eq!(s.effects.on(&anchor), 2);
    assert_eq!(s.effects.shown(&anchor), Some(SUCCESS_GREEN));
    s.effects.advance(5 * 240 + 10);
    assert_eq!(s.effects.shown(&anchor), Some(RUNNING_YELLOW));

    // Clearing (this run's) in the older run leaves the newer run's pulse.
    let cleared = s.run(clear, &older);
    assert!(cleared.is_success(), "{cleared:?}");
    assert_eq!(s.effects.shown(&anchor), Some(RUNNING_YELLOW));
    // The newer run clears its own.
    let cleared = s.run(clear, &newer);
    assert_eq!(cleared.data["cleared"], "1");
    assert_eq!(s.effects.shown(&anchor), None);
}

#[test]
fn clear_by_instance_or_for_every_run_of_the_workflow() {
    let mut s = Setup::new();
    let running = s.action(&set_id(), state("running"));
    let key = pressed(2);
    let anchor = anchor_of(&key);
    let workflow = WorkflowId::new();
    let first = run_of(Some(&key)).with_workflow(workflow);
    let second = run_of(Some(&key)).with_workflow(workflow);
    for run in [&first, &second] {
        s.effects.begin(
            &EffectOwner::Execution(run.execution.unwrap()),
            run.workflow,
        );
    }
    let instance = s.run(running, &first).data["instance"].clone();
    assert!(s.run(running, &second).is_success());

    // Another run cannot clear the first run's instance.
    let by_instance = s.action(
        &clear_id(),
        ActionParameters::new().with(params::INSTANCE, ParameterValue::Text(instance)),
    );
    assert_eq!(s.run(by_instance, &second).data["cleared"], "0");
    assert_eq!(s.run(by_instance, &first).data["cleared"], "1");

    let every_run = s.action(
        &clear_id(),
        ActionParameters::new().with(params::SCOPE, ParameterValue::Choice("workflow".into())),
    );
    assert_eq!(s.run(every_run, &first).data["cleared"], "1");
    assert_eq!(s.effects.on(&anchor), 0);
}

#[test]
fn a_key_s_own_action_keeps_only_what_ends_by_itself() {
    let mut s = Setup::new();
    let key = pressed(5);
    let anchor = anchor_of(&key);
    // A key's own action: no run, the key started it.
    let press = Invocation::default()
        .with_trigger(Some(TriggerContext::from_key(RunOrigin::Key, key.clone())));
    let running = s.action(&set_id(), state("running"));
    let result = s.run(running, &press);
    assert_eq!(result.code.as_deref(), Some(codes::NEEDS_RUN), "{result:?}");
    assert_eq!(s.effects.on(&anchor), 0);

    let flash = s.action(&set_id(), state("succeeded"));
    assert!(s.run(flash, &press).is_success());
    assert_eq!(s.effects.shown(&anchor), Some(SUCCESS_GREEN));

    let persistent = s.action(
        &set_id(),
        state("running")
            .with(
                params::LIFETIME,
                ParameterValue::Choice("persistent".into()),
            )
            .with(params::TIMEOUT_MS, ParameterValue::Integer(60_000)),
    );
    s.effects.advance(2_000);
    assert!(s.run(persistent, &press).is_success());
    assert_eq!(s.effects.shown(&anchor), Some(RUNNING_YELLOW));
    s.effects.advance(60_001);
    assert_eq!(s.effects.shown(&anchor), None);
}

#[test]
fn colours_durations_and_written_out_effects() {
    let mut s = Setup::new();
    let key = pressed(6);
    let anchor = anchor_of(&key);
    let run = run_of(Some(&key));
    let blue = s.action(
        &set_id(),
        state("running")
            .with(params::COLOR, ParameterValue::Text("#1d63ed".into()))
            .with(params::DURATION_MS, ParameterValue::Integer(1_000)),
    );
    assert!(s.run(blue, &run).is_success());
    assert_eq!(s.effects.shown(&anchor), Some(Rgb([0x1d, 0x63, 0xed])));
    s.effects.advance(1_001);
    assert_eq!(s.effects.shown(&anchor), None, "it ended by itself");

    let written = s.action(
        &set_id(),
        state("succeeded").with(
            params::EFFECT,
            ParameterValue::Text(
                r##"{"type":"solid","color":"#ffffff","thickness":2,"radius":0,"durationMs":500}"##
                    .into(),
            ),
        ),
    );
    assert!(s.run(written, &run).is_success());
    assert_eq!(s.effects.shown(&anchor), Some(Rgb([0xff, 0xff, 0xff])));
}

#[test]
fn bad_configurations_are_refused_when_saved() {
    let s = Setup::new();
    let registry = s.engine.registry();
    let refused = |kind: &ActionTypeId, parameters: ActionParameters, key: &str| {
        let error = registry
            .create_instance("bad", kind.clone(), &parameters)
            .expect_err(key);
        assert!(error.to_string().contains(key), "{key}: {error}");
    };
    refused(
        &set_id(),
        state("running").with(params::TARGET, ParameterValue::Choice("layoutKey".into())),
        params::KEY_INDEX,
    );
    refused(
        &set_id(),
        state("running")
            .with(params::TARGET, ParameterValue::Choice("key".into()))
            .with(params::KEY, ParameterValue::Text("key 4".into())),
        params::KEY,
    );
    refused(
        &set_id(),
        state("running").with(params::PROFILE, ParameterValue::Text("builtin:nope".into())),
        params::PROFILE,
    );
    refused(
        &set_id(),
        state("running").with(params::COLOR, ParameterValue::Text("red".into())),
        params::COLOR,
    );
    refused(
        &set_id(),
        state("failed").with(params::DURATION_MS, ParameterValue::Integer(1_000)),
        params::DURATION_MS,
    );
    refused(
        &set_id(),
        state("running").with(
            params::LIFETIME,
            ParameterValue::Choice("persistent".into()),
        ),
        params::TIMEOUT_MS,
    );
    refused(
        &set_id(),
        state("succeeded").with(
            params::EFFECT,
            ParameterValue::Text(r##"{"type":"pulse","color":"#ffffff"}"##.into()),
        ),
        params::EFFECT,
    );
    refused(
        &clear_id(),
        ActionParameters::new()
            .with(params::INSTANCE, ParameterValue::Text("fx-1".into()))
            .with(params::SCOPE, ParameterValue::Choice("all".into())),
        params::SCOPE,
    );
    // A profile of the user's own is saved by its id and looked up when
    // the action runs (this version has none: it fails clearly then).
    let mut s = Setup::new();
    let custom = s.action(
        &set_id(),
        state("running").with(
            params::PROFILE,
            ParameterValue::Text("0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a".into()),
        ),
    );
    let result = s.run(custom, &run_of(Some(&pressed(0))));
    assert_eq!(
        result.code.as_deref(),
        Some("effect-profile-unknown"),
        "{result:?}"
    );
    assert!(
        result.message.contains("no key appearance profile"),
        "{result:?}"
    );
    let registry = s.engine.registry();
    // A key id from a variable is checked when the action runs.
    registry
        .create_instance(
            "later",
            set_id(),
            &state("running")
                .with(params::TARGET, ParameterValue::Choice("key".into()))
                .with(
                    params::KEY,
                    ParameterValue::Template("{{ workflow.trigger.key.id }}".into()),
                ),
        )
        .unwrap();
}

#[test]
fn outside_the_agent_there_are_no_key_effects() {
    let mut modules = ModuleRegistry::new(Os::Linux);
    modules.register(Box::new(KeyEffectsModule::new())).unwrap();
    let engine = Engine::new(modules.action_registry());
    let mut profile = Profile::new("Work");
    let instance = engine
        .registry()
        .create_instance("fx", set_id(), &state("running"))
        .unwrap();
    let id = instance.id;
    profile.actions.push(instance);
    let mut context = ActiveProjectContext::new(&profile);
    let result = engine
        .run_action_from(
            &profile,
            &MachineConfig::new(Os::Linux),
            &mut context,
            id,
            &run_of(Some(&pressed(0))),
        )
        .unwrap();
    assert_eq!(result.code.as_deref(), Some(codes::UNAVAILABLE));
}

#[test]
fn a_sensitive_value_never_becomes_part_of_an_effect() {
    use deckpilot_core::resolution::{Interpolation, Provenances};
    let effects = Effects::new();
    let profile = Profile::new("Work");
    let machine = MachineConfig::new(Os::Linux);
    let provenance = Provenances::default().with_interpolation(
        params::COLOR,
        Interpolation {
            sensitive: true,
            ..Interpolation::default()
        },
    );
    let context = deckpilot_core::ExecutionContext::new(&profile, None, &machine)
        .with_key_effects(effects.as_ref())
        .with_provenance(&provenance);
    let result = SetEffect::new().execute(
        &state("running").with(params::COLOR, ParameterValue::Text("#123456".into())),
        &context,
    );
    assert_eq!(result.code.as_deref(), Some(codes::SENSITIVE_VALUE));
    assert!(!result.message.contains("#123456"), "{result:?}");
    assert!(effects.registry.lock().unwrap().is_empty());
}

/// What the desktop editor saves for new Set and Clear Key Effect actions
/// (`apps/desktop/src/lib/key-effects.contract.json`, built there with the
/// editor's own `buildParameters` from these very schemas) is accepted
/// when saved and runs.
#[test]
fn what_the_editor_saves_is_accepted_and_runs() {
    let contract: serde_json::Value = serde_json::from_str(include_str!(
        "../../../apps/desktop/src/lib/key-effects.contract.json"
    ))
    .unwrap();
    // The editor's schemas are the definitions.
    for (id, handler) in [
        (SET, Box::new(SetEffect::new()) as Box<dyn ActionHandler>),
        (CLEAR, Box::new(ClearEffect::new())),
    ] {
        assert_eq!(
            contract["types"][id],
            serde_json::to_value(&handler.definition().parameters).unwrap(),
            "{id}: regenerate the contract's types"
        );
    }
    let cases = contract["cases"].as_array().unwrap();
    assert!(cases.len() >= 7);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let kind = ActionTypeId::new(case["actionType"].as_str().unwrap()).unwrap();
        let saved: ActionParameters = serde_json::from_value(case["saved"].clone()).unwrap();
        let saved_instance =
            |case: &serde_json::Value| case["saved"].get(params::INSTANCE).cloned();
        let mut s = Setup::new();
        let action = s.action(&kind, saved);
        let key = pressed(2);
        // On the trigger key; a Clear by Instance alone also in a run no
        // key started (it is found on any key).
        let trigger = saved_instance(case).is_none().then_some(&key);
        let result = s.run(action, &run_of(trigger));
        assert!(result.is_success(), "{name}: {result:?}");
    }
}

/// The user's own profiles, as the agent keeps them from its store.
struct Stored(Vec<deckpilot_core::key_effects::EffectProfile>);

impl deckpilot_core::key_effects::EffectProfiles for Stored {
    fn profile(
        &self,
        id: &deckpilot_core::key_effects::EffectProfileId,
    ) -> Option<deckpilot_core::key_effects::EffectProfile> {
        self.0.iter().find(|p| p.id == *id).cloned()
    }
}

/// A stored custom profile works by its id: its own effects show; one
/// deleted meanwhile fails clearly, and no look is invented.
#[test]
fn a_stored_custom_profile_is_used_by_its_id() {
    use deckpilot_core::key_effects::{EffectProfile, EffectSpec};
    let violet = Rgb([0x7c, 0x3a, 0xed]);
    let mut mine = EffectProfile::terminal_status();
    mine.id = "0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a".parse().unwrap();
    mine.name = "Deploy".into();
    mine.succeeded = Some(EffectSpec::flash(violet, 3));
    let mut s = Setup::new();
    s.engine =
        std::mem::take(&mut s.engine).with_effect_profiles(Arc::new(Stored(vec![mine.clone()])));
    let set = s.action(
        &set_id(),
        state("succeeded").with(params::PROFILE, ParameterValue::Text(mine.id.to_string())),
    );
    let key = pressed(3);
    let result = s.run(set, &run_of(Some(&key)));
    assert!(result.is_success(), "{result:?}");
    assert_eq!(s.effects.shown(&anchor_of(&key)), Some(violet));

    // Deleted: the same action fails with its stable code.
    s.engine = std::mem::take(&mut s.engine).with_effect_profiles(Arc::new(Stored(Vec::new())));
    let result = s.run(set, &run_of(Some(&key)));
    assert_eq!(
        result.code.as_deref(),
        Some("effect-profile-unknown"),
        "{result:?}"
    );
}

/// Set Key Effect looks its profile up once a run: a delete meanwhile can
/// never turn the answer into another error.
#[test]
fn the_profile_is_looked_up_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counting(Stored, Arc<AtomicUsize>);
    impl deckpilot_core::key_effects::EffectProfiles for Counting {
        fn profile(
            &self,
            id: &deckpilot_core::key_effects::EffectProfileId,
        ) -> Option<deckpilot_core::key_effects::EffectProfile> {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.profile(id)
        }
    }
    let mut mine = deckpilot_core::key_effects::EffectProfile::terminal_status();
    mine.id = "0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a".parse().unwrap();
    mine.name = "Deploy".into();
    let lookups = Arc::new(AtomicUsize::new(0));
    let mut s = Setup::new();
    s.engine = std::mem::take(&mut s.engine).with_effect_profiles(Arc::new(Counting(
        Stored(vec![mine.clone()]),
        lookups.clone(),
    )));
    let set = s.action(
        &set_id(),
        state("running").with(params::PROFILE, ParameterValue::Text(mine.id.to_string())),
    );
    assert!(s.run(set, &run_of(Some(&pressed(1)))).is_success());
    assert_eq!(lookups.load(Ordering::SeqCst), 1);
}
