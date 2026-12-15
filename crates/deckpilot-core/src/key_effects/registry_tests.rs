//! The registry's rules, with explicit times.

use std::time::Duration;

use deckpilot_device::{ControlId, DeviceId, DeviceModelId};

use super::*;
use crate::{ExecutionId, LayoutId, PageId, WorkflowId};

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

struct Fixture {
    device: DeviceId,
    layout: LayoutId,
    page: PageId,
}

impl Fixture {
    fn new() -> Self {
        Self {
            device: DeviceId {
                model: DeviceModelId::new("elgato-stream-deck-mk2"),
                serial: "A/1#x".into(),
            },
            layout: LayoutId::new(),
            page: PageId::new(),
        }
    }

    fn key(&self, index: u16) -> KeyAnchor {
        KeyAnchor {
            device: self.device.clone(),
            layout: self.layout,
            page: self.page,
            control: ControlId::Key { index },
        }
    }

    #[expect(clippy::unnecessary_wraps, reason = "what `visible` takes")]
    fn shown(&self) -> Option<(LayoutId, PageId)> {
        Some((self.layout, self.page))
    }
}

fn run() -> EffectOwner {
    EffectOwner::Execution(ExecutionId::new())
}

fn request(owner: &EffectOwner, spec: EffectSpec, layer: EffectLayer) -> EffectRequest {
    EffectRequest {
        owner: owner.clone(),
        target: EffectTarget::Trigger,
        spec,
        layer,
        lifetime: Lifetime::Scoped,
    }
}

fn running(owner: &EffectOwner) -> EffectRequest {
    request(
        owner,
        EffectSpec::pulse(RUNNING_YELLOW),
        EffectLayer::Activity,
    )
}

fn succeeded(owner: &EffectOwner) -> EffectRequest {
    request(
        owner,
        EffectSpec::flash(SUCCESS_GREEN, 5),
        EffectLayer::Completion,
    )
}

fn failed(owner: &EffectOwner) -> EffectRequest {
    request(
        owner,
        EffectSpec::flash(FAILURE_RED, 5),
        EffectLayer::Completion,
    )
}

/// The colour drawn on `key` at `now`, if any.
fn color(registry: &EffectRegistry, f: &Fixture, key: u16, now: Duration) -> Option<Rgb> {
    let visible = registry.visible(&f.device, f.shown(), now);
    let effects = visible.get(&ControlId::Key { index: key })?;
    top(effects, now).map(|effect| effect.spec.color())
}

#[test]
fn key_references_round_trip_and_are_validated() {
    let f = Fixture::new();
    let anchor = f.key(14);
    let text = anchor.key_ref().to_string();
    assert!(
        text.starts_with("dk1:elgato-stream-deck-mk2#A%2F1#x/"),
        "{text}"
    );
    assert!(text.ends_with("/key-14"), "{text}");
    let parsed: KeyRef = text.parse().unwrap();
    assert_eq!(parsed.anchor(), &anchor);
    for control in [
        ControlId::Encoder { index: 2 },
        ControlId::TouchZone { index: 0 },
    ] {
        let anchor = KeyAnchor {
            control,
            ..f.key(0)
        };
        let parsed: KeyRef = anchor.key_ref().to_string().parse().unwrap();
        assert_eq!(parsed.anchor(), &anchor);
    }
    for bad in [
        "",
        "dk2:a#b/x/y/key-1",
        &text.replace("key-14", "key-x"),
        &text.replace("key-14", "dial-1"),
        &text.replace("key-14", "key-70000"),
        &format!("{text}\n"),
        &format!("dk1:#serial/{}/{}/key-1", f.layout, f.page),
        &format!("dk1:model/{}/{}/key-1", f.layout, f.page),
        &format!("dk1:m#s/not-a-uuid/{}/key-1", f.page),
        &"x".repeat(crate::key_id::MAX_KEY_ID + 1),
        // The unescaped form and `touch` kind the registry once wrote.
        &format!("dk1:{}/{}/{}/key-1", f.key(0).device, f.layout, f.page),
        &text.replace("key-14", "touch-1"),
    ] {
        assert_eq!(
            bad.parse::<KeyRef>(),
            Err(EffectRefusal::InvalidTarget),
            "{bad}"
        );
    }
    assert_eq!(
        "fx-12".parse::<EffectInstanceId>(),
        Ok(EffectInstanceId(12))
    );
    assert_eq!(EffectInstanceId(12).to_string(), "fx-12");
    for bad in ["fx-", "fx-1a", "12", "fx--1"] {
        assert!(bad.parse::<EffectInstanceId>().is_err(), "{bad}");
    }
}

#[test]
fn targets_resolve_from_the_trigger_key_only() {
    let f = Fixture::new();
    let trigger = f.key(3);
    assert_eq!(
        EffectTarget::Trigger.resolve(Some(&trigger)),
        Ok(trigger.clone())
    );
    assert_eq!(
        EffectTarget::LayoutKey { index: 7 }.resolve(Some(&trigger)),
        Ok(f.key(7))
    );
    assert_eq!(
        EffectTarget::Trigger.resolve(None),
        Err(EffectRefusal::NoTriggerKey)
    );
    assert_eq!(
        EffectTarget::LayoutKey { index: 7 }.resolve(None),
        Err(EffectRefusal::NoTriggerKey)
    );
    let other = KeyAnchor {
        page: PageId::new(),
        ..f.key(1)
    };
    assert_eq!(EffectTarget::Key(other.key_ref()).resolve(None), Ok(other));
    // Without a trigger key, nothing is set and nothing invented.
    let mut registry = EffectRegistry::default();
    assert_eq!(
        registry
            .set(running(&run()), None, ms(0))
            .unwrap_err()
            .code(),
        "no-trigger-key"
    );
    assert!(registry.is_empty());
}

#[test]
fn invalid_specs_are_refused() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let owner = run();
    let mut bad = running(&owner);
    bad.spec = EffectSpec::flash(SUCCESS_GREEN, 0);
    let refusal = registry.set(bad, Some(&f.key(0)), ms(0)).unwrap_err();
    assert_eq!(refusal.code(), "effect-invalid");
    // A completion effect that never ends by itself is refused…
    let endless = request(
        &owner,
        EffectSpec::pulse(RUNNING_YELLOW),
        EffectLayer::Completion,
    );
    assert_eq!(
        registry.set(endless.clone(), Some(&f.key(0)), ms(0)),
        Err(EffectRefusal::Invalid(EffectError::CompletionUnbounded))
    );
    // …unless it is persistent with a timeout, which is bounded too.
    let persistent = EffectRequest {
        lifetime: Lifetime::Persistent { timeout_ms: 5_000 },
        ..endless
    };
    assert!(
        registry
            .set(persistent.clone(), Some(&f.key(0)), ms(0))
            .is_ok()
    );
    let too_long = EffectRequest {
        lifetime: Lifetime::Persistent {
            timeout_ms: 86_400_001,
        },
        ..persistent
    };
    assert_eq!(
        registry
            .set(too_long, Some(&f.key(0)), ms(0))
            .unwrap_err()
            .code(),
        "effect-invalid"
    );
}

#[test]
fn the_same_owner_key_and_layer_replace_and_never_stack() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let owner = run();
    let key = f.key(0);
    let (first, changed) = registry.set(running(&owner), Some(&key), ms(0)).unwrap();
    assert_eq!(
        changed.into_iter().collect::<Vec<_>>(),
        std::slice::from_ref(&f.device)
    );
    let mut blue = running(&owner);
    blue.spec = EffectSpec::pulse(Rgb([0, 0, 255]));
    let (second, _) = registry.set(blue, Some(&key), ms(10)).unwrap();
    assert_ne!(first, second, "a new instance");
    assert_eq!(registry.on(&key), [second], "the old one stopped");
    assert_eq!(color(&registry, &f, 0, ms(20)), Some(Rgb([0, 0, 255])));
    // Repeated sets never accumulate.
    for at in 0..100 {
        registry
            .set(running(&owner), Some(&key), ms(20 + at))
            .unwrap();
    }
    assert_eq!(registry.len(), 1);
}

#[test]
fn completion_replaces_only_the_same_owners_activity() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let (older, newer) = (run(), run());
    registry.begin(&older, None);
    registry.begin(&newer, None);
    let key = f.key(0);
    registry.set(running(&older), Some(&key), ms(0)).unwrap();
    let (newer_pulse, _) = registry.set(running(&newer), Some(&key), ms(10)).unwrap();
    // The newer run's pulse is drawn (same layer, later owner).
    assert_eq!(top_instance(&registry, &f, 0, ms(20)), Some(newer_pulse));
    // The older run completes: its own pulse stops, the newer one's not.
    let (flash, _) = registry
        .set(succeeded(&older), Some(&key), ms(100))
        .unwrap();
    assert_eq!(registry.on(&key), [flash, newer_pulse]);
    // Completion beats activity: the older run's flash shows briefly…
    assert_eq!(color(&registry, &f, 0, ms(150)), Some(SUCCESS_GREEN));
    // …and when it is over the newer run's pulse resumes by itself.
    assert_eq!(
        color(&registry, &f, 0, ms(100 + 1_200)),
        Some(RUNNING_YELLOW)
    );
    assert_eq!(top_instance(&registry, &f, 0, ms(1_300)), Some(newer_pulse));
}

#[test]
fn an_older_run_never_overwrites_a_newer_runs_result() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let (older, newer) = (run(), run());
    registry.begin(&older, None);
    registry.begin(&newer, None);
    let key = f.key(0);
    // The newer run finishes first and fails; the older succeeds later.
    let (newer_result, _) = registry.set(failed(&newer), Some(&key), ms(0)).unwrap();
    let (older_result, _) = registry.set(succeeded(&older), Some(&key), ms(50)).unwrap();
    // Both are kept (the older one is not a replacement), but the newer
    // run's result is the one drawn: owner order decides, not set order.
    assert_eq!(registry.on(&key), [newer_result, older_result]);
    assert_eq!(color(&registry, &f, 0, ms(60)), Some(FAILURE_RED));
    // A completion flash never clears an unrelated effect, and a newer
    // run never stops an older run's effect.
    let (pulse, _) = registry.set(running(&older), Some(&key), ms(70)).unwrap();
    registry.set(succeeded(&newer), Some(&key), ms(80)).unwrap();
    assert!(registry.on(&key).contains(&pulse));
}

fn top_instance(
    registry: &EffectRegistry,
    f: &Fixture,
    key: u16,
    now: Duration,
) -> Option<EffectInstanceId> {
    let visible = registry.visible(&f.device, f.shown(), now);
    top(visible.get(&ControlId::Key { index: key })?, now).map(|effect| effect.instance)
}

#[test]
fn layers_rank_before_owners() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let (older, newer) = (run(), run());
    registry.begin(&older, None);
    registry.begin(&newer, None);
    let key = f.key(0);
    let status = request(
        &newer,
        EffectSpec::solid(CANCELLED_GREY),
        EffectLayer::Status,
    );
    registry.set(status, Some(&key), ms(0)).unwrap();
    let (activity, _) = registry.set(running(&older), Some(&key), ms(0)).unwrap();
    assert_eq!(top_instance(&registry, &f, 0, ms(1)), Some(activity));
}

#[test]
fn owners_clear_only_their_own_effects() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let (mine, theirs) = (run(), run());
    let key = f.key(0);
    let (my_pulse, _) = registry.set(running(&mine), Some(&key), ms(0)).unwrap();
    let (their_pulse, _) = registry.set(running(&theirs), Some(&key), ms(0)).unwrap();
    // Another owner's instance id clears nothing.
    let (count, _) = registry
        .clear(&mine, None, None, ClearScope::Instance(their_pulse), ms(1))
        .unwrap();
    assert_eq!(count, 0);
    let (count, changed) = registry
        .clear(
            &mine,
            Some(&EffectTarget::Trigger),
            Some(&key),
            ClearScope::Owner,
            ms(1),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert!(changed.contains(&f.device));
    assert_eq!(registry.on(&key), [their_pulse]);
    assert!(!registry.on(&key).contains(&my_pulse));
    // By instance, its own.
    let (count, _) = registry
        .clear(
            &theirs,
            None,
            None,
            ClearScope::Instance(their_pulse),
            ms(2),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert!(registry.is_empty());
}

#[test]
fn clearing_a_workflow_or_all_is_for_workflow_runs_only() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let workflow = WorkflowId::new();
    let (first, second, other) = (run(), run(), run());
    registry.begin(&first, Some(workflow));
    registry.begin(&second, Some(workflow));
    registry.begin(&other, Some(WorkflowId::new()));
    let plugin = EffectOwner::Plugin {
        plugin: "dev.example.fx".into(),
        execution: None,
    };
    for (index, owner) in [&first, &second, &other, &plugin].into_iter().enumerate() {
        let key = f.key(u16::try_from(index).unwrap());
        registry.set(running(owner), Some(&key), ms(0)).unwrap();
    }
    for scope in [ClearScope::Workflow, ClearScope::All] {
        assert_eq!(
            registry.clear(&plugin, None, None, scope, ms(1)),
            Err(EffectRefusal::TargetNotPermitted)
        );
        assert_eq!(
            registry.clear(&EffectOwner::Session(1), None, None, scope, ms(1)),
            Err(EffectRefusal::TargetNotPermitted)
        );
    }
    let (count, _) = registry
        .clear(&first, None, None, ClearScope::Workflow, ms(1))
        .unwrap();
    assert_eq!(count, 2, "both runs of the workflow");
    assert_eq!(registry.len(), 2);
    let (count, _) = registry
        .clear(
            &first,
            Some(&EffectTarget::Key(f.key(3).key_ref())),
            None,
            ClearScope::All,
            ms(2),
        )
        .unwrap();
    assert_eq!(count, 1, "everyone's on that key");
    assert_eq!(registry.len(), 1);
}

#[test]
fn an_ended_owner_keeps_only_completion_and_persistent_effects() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let owner = run();
    registry.begin(&owner, None);
    registry
        .set(running(&owner), Some(&f.key(0)), ms(0))
        .unwrap();
    let (flash, _) = registry
        .set(succeeded(&owner), Some(&f.key(1)), ms(0))
        .unwrap();
    let persistent = EffectRequest {
        lifetime: Lifetime::Persistent { timeout_ms: 10_000 },
        ..request(
            &owner,
            EffectSpec::solid(CANCELLED_GREY),
            EffectLayer::Status,
        )
    };
    let (kept, _) = registry.set(persistent, Some(&f.key(2)), ms(0)).unwrap();
    let changed = registry.end(&owner, ms(100));
    assert!(changed.contains(&f.device));
    assert!(registry.on(&f.key(0)).is_empty(), "the pulse stopped");
    assert_eq!(registry.on(&f.key(1)), [flash], "the flash runs out");
    assert_eq!(registry.on(&f.key(2)), [kept]);
    // A scoped activity of an ended owner would never be cleaned up.
    assert_eq!(
        registry.set(running(&owner), Some(&f.key(3)), ms(200)),
        Err(EffectRefusal::OwnerEnded)
    );
    // The flash and the persistent border end on their own, the flash
    // first: the service wakes at each end and tells watchers, without
    // letting go of them (`next_end_after`, `ending_between`).
    assert_eq!(registry.next_end_after(ms(100)), Some(ms(1_200)));
    assert!(registry.ending_between(ms(100), ms(1_199)).is_empty());
    assert!(
        registry
            .ending_between(ms(100), ms(1_200))
            .contains(&f.device)
    );
    assert_eq!(registry.on(&f.key(1)), [flash], "still there until pruned");
    assert_eq!(registry.next_end_after(ms(1_200)), Some(ms(10_000)));
    assert!(registry.ending_between(ms(1_200), ms(9_999)).is_empty());
    assert!(registry.prune(ms(1_199)).is_empty());
    assert!(registry.prune(ms(1_200)).contains(&f.device));
    assert_eq!(registry.on(&f.key(1)), []);
    assert_eq!(registry.on(&f.key(2)), [kept]);
    registry.prune(ms(10_000));
    assert!(registry.is_empty());
    assert_eq!(
        registry.next_end_after(ms(0)),
        None,
        "nothing ends by itself"
    );
    assert_eq!(registry.owners(), 1, "the ended owner is remembered");
    assert_eq!(
        registry.set(running(&owner), Some(&f.key(3)), ms(20_000)),
        Err(EffectRefusal::OwnerEnded)
    );
}

/// A plugin's ended owner (its invocation or run is over, or the plugin
/// stopped) sets nothing, not even an effect that would outlive it.
#[test]
fn an_ended_plugin_owner_sets_nothing() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let owner = EffectOwner::Plugin {
        plugin: "acme.effects".into(),
        execution: Some(ExecutionId::new()),
    };
    registry.begin(&owner, None);
    registry
        .set(running(&owner), Some(&f.key(0)), ms(0))
        .unwrap();
    registry.end_plugin("acme.effects", ms(10));
    assert!(registry.is_empty());
    let persistent = EffectRequest {
        lifetime: Lifetime::Persistent {
            timeout_ms: 3_600_000,
        },
        ..running(&owner)
    };
    for late in [persistent, succeeded(&owner), running(&owner)] {
        assert_eq!(
            registry.set(late, Some(&f.key(1)), ms(20)),
            Err(EffectRefusal::OwnerEnded)
        );
    }
    assert!(registry.is_empty());
    // A new start of the same owner (the plugin runs again in that run)
    // may set effects again.
    registry.begin(&owner, None);
    registry
        .set(succeeded(&owner), Some(&f.key(1)), ms(30))
        .unwrap();
}

#[test]
fn an_owner_that_ended_with_nothing_left_still_cannot_set_scoped_effects() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let (stale, newer) = (run(), run());
    registry.begin(&stale, None);
    registry.begin(&newer, None);
    registry
        .set(running(&stale), Some(&f.key(0)), ms(0))
        .unwrap();
    registry.end(&stale, ms(10));
    assert!(registry.is_empty());
    // A late set (an end/set race) is refused, not begun again as the
    // newest owner…
    assert_eq!(
        registry.set(running(&stale), Some(&f.key(3)), ms(20)),
        Err(EffectRefusal::OwnerEnded)
    );
    assert!(registry.is_empty());
    // …and its late completion still ranks by when it started.
    let (newer_result, _) = registry
        .set(failed(&newer), Some(&f.key(0)), ms(30))
        .unwrap();
    registry
        .set(succeeded(&stale), Some(&f.key(0)), ms(40))
        .unwrap();
    assert_eq!(top_instance(&registry, &f, 0, ms(50)), Some(newer_result));
    // Many ended runs: remembered, but bounded.
    for at in 0..3_000 {
        let owner = run();
        registry.begin(&owner, None);
        registry.end(&owner, ms(100 + at));
    }
    assert!(registry.owners() <= 1024, "{}", registry.owners());
}

#[test]
fn effects_are_drawn_only_on_the_page_they_were_set_on() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let owner = run();
    registry
        .set(running(&owner), Some(&f.key(4)), ms(0))
        .unwrap();
    assert_eq!(registry.visible(&f.device, f.shown(), ms(1)).len(), 1);
    // Another page, another layout, locked: hidden, not moved.
    assert!(
        registry
            .visible(&f.device, Some((f.layout, PageId::new())), ms(1))
            .is_empty()
    );
    assert!(
        registry
            .visible(&f.device, Some((LayoutId::new(), f.page)), ms(1))
            .is_empty()
    );
    assert!(registry.visible(&f.device, None, ms(1)).is_empty());
    let other = DeviceId {
        serial: "B".into(),
        ..f.device.clone()
    };
    assert!(registry.visible(&other, f.shown(), ms(1)).is_empty());
    // Back: still there, its clock ran on.
    let visible = registry.visible(&f.device, f.shown(), ms(5_000));
    let effect = visible[&ControlId::Key { index: 4 }][0];
    assert_eq!(effect.started, ms(0));
}

#[test]
fn keys_hold_at_most_four_effects() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let key = f.key(0);
    let owners: Vec<EffectOwner> = (0..5).map(|_| run()).collect();
    for owner in &owners {
        registry.begin(owner, None);
    }
    let ids: Vec<EffectInstanceId> = owners
        .iter()
        .map(|owner| registry.set(running(owner), Some(&key), ms(0)).unwrap().0)
        .collect();
    // The fifth evicted the lowest (the oldest owner's).
    assert_eq!(registry.on(&key).len(), 4);
    assert!(!registry.on(&key).contains(&ids[0]));
    // One that would rank below all four is refused rather than evicting.
    let oldest = &owners[0];
    let status = request(
        oldest,
        EffectSpec::solid(CANCELLED_GREY),
        EffectLayer::Status,
    );
    assert_eq!(
        registry.set(status, Some(&key), ms(1)),
        Err(EffectRefusal::Limit)
    );
    // Plugins are refused, never evict.
    let plugin = EffectOwner::Plugin {
        plugin: "dev.example.fx".into(),
        execution: None,
    };
    let refused = registry.set(succeeded(&plugin), Some(&key), ms(2));
    assert_eq!(refused, Err(EffectRefusal::Limit));
    assert_eq!(registry.on(&key).len(), 4);
}

#[test]
fn owners_plugins_devices_and_the_agent_are_bounded() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let owner = run();
    for index in 0..16 {
        registry
            .set(running(&owner), Some(&f.key(index)), ms(0))
            .unwrap();
    }
    assert_eq!(
        registry.set(running(&owner), Some(&f.key(16)), ms(0)),
        Err(EffectRefusal::Limit)
    );
    // Replacing one of its own is not over the limit.
    assert!(
        registry
            .set(running(&owner), Some(&f.key(3)), ms(0))
            .is_ok()
    );
    // A device holds 32.
    let second = run();
    for index in 16..32 {
        registry
            .set(running(&second), Some(&f.key(index)), ms(0))
            .unwrap();
    }
    assert_eq!(
        registry.set(running(&run()), Some(&f.key(40)), ms(0)),
        Err(EffectRefusal::Limit)
    );
    // A plugin holds 8, across its invocations.
    let mut registry = EffectRegistry::default();
    for index in 0..8 {
        let owner = EffectOwner::Plugin {
            plugin: "dev.example.fx".into(),
            execution: Some(ExecutionId::new()),
        };
        registry
            .set(
                running(&owner),
                Some(&f.key(index)),
                ms(u64::from(index) * 1_000),
            )
            .unwrap();
    }
    let ninth = EffectOwner::Plugin {
        plugin: "dev.example.fx".into(),
        execution: None,
    };
    assert_eq!(
        registry.set(running(&ninth), Some(&f.key(9)), ms(10_000)),
        Err(EffectRefusal::Limit)
    );
    // The agent holds 256 in all.
    let mut registry = EffectRegistry::default();
    let mut set = 0;
    'devices: for device in 0..10 {
        let device = DeviceId {
            serial: format!("D{device}"),
            ..f.device.clone()
        };
        for index in 0..32 {
            let anchor = KeyAnchor {
                device: device.clone(),
                ..f.key(index)
            };
            if registry.set(running(&run()), Some(&anchor), ms(0)).is_err() {
                break 'devices;
            }
            set += 1;
        }
    }
    assert_eq!(set, 256);
}

#[test]
fn plugins_are_rate_limited() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let plugin = EffectOwner::Plugin {
        plugin: "dev.example.fx".into(),
        execution: None,
    };
    // A burst of 10, then 5 a second.
    for _ in 0..10 {
        registry
            .set(running(&plugin), Some(&f.key(0)), ms(0))
            .unwrap();
    }
    assert_eq!(
        registry.set(running(&plugin), Some(&f.key(0)), ms(0)),
        Err(EffectRefusal::Rate)
    );
    assert_eq!(
        registry.clear(&plugin, None, None, ClearScope::Owner, ms(100)),
        Err(EffectRefusal::Rate)
    );
    assert!(
        registry
            .set(running(&plugin), Some(&f.key(0)), ms(200))
            .is_ok()
    );
    assert_eq!(
        registry.set(running(&plugin), Some(&f.key(0)), ms(200)),
        Err(EffectRefusal::Rate)
    );
    // Workflow runs are not rate limited (bounded by their own count).
    let owner = run();
    for _ in 0..100 {
        registry
            .set(running(&owner), Some(&f.key(1)), ms(200))
            .unwrap();
    }
    // A plugin that stops takes everything of its own with it.
    let persistent = EffectRequest {
        lifetime: Lifetime::Persistent { timeout_ms: 60_000 },
        ..running(&plugin)
    };
    registry
        .set(persistent, Some(&f.key(2)), ms(5_000))
        .unwrap();
    let changed = registry.end_plugin("dev.example.fx", ms(5_001));
    assert!(changed.contains(&f.device));
    assert_eq!(registry.on(&f.key(0)), []);
    assert_eq!(registry.on(&f.key(2)), []);
    assert_eq!(registry.len(), 1, "the run's pulse stays");
}

#[test]
fn finished_effects_are_forgotten_and_owners_do_not_accumulate() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    for at in 0..2_000_u64 {
        let owner = run();
        registry.begin(&owner, None);
        registry
            .set(succeeded(&owner), Some(&f.key(0)), ms(at * 10))
            .unwrap();
        registry.end(&owner, ms(at * 10));
    }
    // At most the flashes still running (1.2 s at 10 ms apart) remain.
    assert!(registry.len() <= 4, "{}", registry.len());
    assert!(registry.owners() <= 1024, "{}", registry.owners());
    // Runs that never end are bounded too.
    for _ in 0..2_000 {
        registry.begin(&run(), None);
    }
    assert!(registry.owners() <= 1024);
    registry.prune(ms(1_000_000));
    assert!(registry.is_empty());
}

#[test]
fn the_drawn_effect_is_the_top_one_unless_it_is_between_flashes() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    let owner = run();
    let other = run();
    registry.begin(&owner, None);
    registry.begin(&other, None);
    let key = f.key(0);
    registry.set(running(&owner), Some(&key), ms(0)).unwrap();
    registry.set(succeeded(&other), Some(&key), ms(0)).unwrap();
    let visible = registry.visible(&f.device, f.shown(), ms(0));
    let effects = &visible[&ControlId::Key { index: 0 }];
    // On: the flash's green border.
    assert_eq!(
        drawn(effects, ms(10)).map(|(_, o)| o.color),
        Some(SUCCESS_GREEN)
    );
    // Off between flashes: nothing drawn (the pulse does not show through).
    assert_eq!(drawn(effects, ms(130)), None);
    // Over: the pulse.
    assert_eq!(
        drawn(effects, ms(1_250)).map(|(_, o)| o.color),
        Some(RUNNING_YELLOW)
    );
    // Its next change is the flash's next edge.
    let top = top(effects, ms(10)).unwrap();
    assert_eq!(top.next_change(ms(10), 100), Some(ms(120)));
}

#[test]
fn clear_all_empties_the_registry() {
    let f = Fixture::new();
    let mut registry = EffectRegistry::default();
    registry
        .set(running(&run()), Some(&f.key(0)), ms(0))
        .unwrap();
    let changed = registry.clear_all();
    assert!(changed.contains(&f.device));
    assert!(registry.is_empty());
    assert_eq!(registry.owners(), 0);
}
