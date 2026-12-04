//! Plugin API 1.15's operations (`docs/key-effects.md`, "Plugins"):
//! `keyEffect.set` and `keyEffect.clear` need the `keyEffects` grant, and
//! its scope must reach the kind of target. The key itself, the effect's
//! bounds and the plugin's limits are the agent's (`executor/key_effects.rs`).

use std::sync::Arc;

use deckpilot_plugin_abi::CapabilityRequest;
use deckpilot_plugin_abi::capability::{RunContext, RunTrigger};
use deckpilot_plugin_abi::key_effects::{
    Effect, EffectTarget, FlashRestore, KeyEffectClear, KeyEffectSet, KeyEffectsScope,
};
use deckpilot_plugin_broker::*;

fn session(perms: &str) -> (Session, Arc<MemoryAudit>) {
    let audit = Arc::new(MemoryAudit::new(10_000));
    let broker = Broker::new(
        audit.clone(),
        Arc::new(ManualClock::default()),
        RateLimits::default(),
    );
    let plugin = PluginId::new("com.example.effects").unwrap();
    broker
        .set_grants(&plugin, &ApprovedPermissions::from_json(perms).unwrap())
        .unwrap();
    (broker.session(plugin), audit)
}

fn flash() -> Effect {
    Effect::Flash {
        color: "#22c55e".into(),
        count: 5,
        on_ms: 120,
        off_ms: 120,
        thickness: 6,
        radius: 8,
        restore: FlashRestore::Restore,
    }
}

fn set(target: EffectTarget) -> CapabilityRequest {
    CapabilityRequest::KeyEffectSet(KeyEffectSet {
        target,
        effect: flash(),
        layer: None,
        persistent_timeout_ms: None,
    })
}

fn clear(target: Option<EffectTarget>) -> CapabilityRequest {
    CapabilityRequest::KeyEffectClear(KeyEffectClear {
        instance: None,
        target,
    })
}

fn key() -> RunContext {
    RunContext::direct(RunTrigger::Key)
}

fn targets() -> [EffectTarget; 3] {
    [
        EffectTarget::Trigger,
        EffectTarget::LayoutKey(2),
        EffectTarget::Key("dk1:20#A/l/p/key-1".into()),
    ]
}

#[test]
fn nothing_without_the_grant() {
    // An older plugin, or one that did not ask: every op refused, and
    // audited.
    let (none, audit) = session(r#"[{"kind":"notifications"}]"#);
    for request in targets()
        .into_iter()
        .map(set)
        .chain([clear(None), clear(Some(EffectTarget::Trigger))])
    {
        assert_eq!(
            none.authorize_in(&request, Some(&key())).denial(),
            Some(DenyReason::NotGranted),
            "{}",
            request.op()
        );
    }
    assert_eq!(audit.records().len(), 5);
    assert_eq!(
        DenyReason::NotGranted.call_error_code(),
        deckpilot_plugin_abi::CallErrorCode::NotPermitted
    );
}

#[test]
fn the_scope_must_reach_the_kind_of_target() {
    use KeyEffectsScope::{Devices, Layout, Trigger};
    for (scope, reaches) in [
        (Trigger, [true, false, false]),
        (Layout, [true, true, true]),
        (Devices, [true, true, true]),
    ] {
        let (session, _) = session(&format!(r#"[{{"kind":"keyEffects","scope":"{scope}"}}]"#));
        for (target, allowed) in targets().into_iter().zip(reaches) {
            for request in [set(target.clone()), clear(Some(target.clone()))] {
                let decision = session.authorize_in(&request, Some(&key()));
                if allowed {
                    assert!(decision.is_allowed(), "{scope} {target:?} {}", request.op());
                    match decision {
                        Decision::Allow(
                            Allowed::KeyEffectSet { scope: s, .. }
                            | Allowed::KeyEffectClear { scope: s, .. },
                        ) => assert_eq!(s, scope, "the executor gets the scope"),
                        other => panic!("{other:?}"),
                    }
                } else {
                    assert_eq!(
                        decision.denial(),
                        Some(DenyReason::EffectTargetNotPermitted),
                        "{scope} {target:?}"
                    );
                }
            }
        }
        // Clearing its own effects without a target is always allowed.
        assert!(
            session
                .authorize_in(&clear(None), Some(&key()))
                .is_allowed()
        );
    }
}

#[test]
fn the_refusal_names_its_code() {
    let text = DenyReason::EffectTargetNotPermitted.to_string();
    assert!(text.starts_with("effect-target-not-permitted:"), "{text}");
    assert_eq!(
        DenyReason::EffectTargetNotPermitted.call_error_code(),
        deckpilot_plugin_abi::CallErrorCode::NotPermitted
    );
}

#[test]
fn a_grant_is_recorded_once() {
    let twice =
        r#"[{"kind":"keyEffects","scope":"trigger"},{"kind":"keyEffects","scope":"devices"}]"#;
    let approved = ApprovedPermissions::from_json(twice).unwrap();
    assert!(Grants::derive(&approved).is_err());
    let unknown = r#"[{"kind":"keyEffects","scope":"everything"}]"#;
    assert!(ApprovedPermissions::from_json(unknown).is_err());
    let one = r#"[{"kind":"keyEffects","scope":"layout"}]"#;
    let grants = Grants::derive(&ApprovedPermissions::from_json(one).unwrap()).unwrap();
    assert_eq!(grants.key_effects(), Some(KeyEffectsScope::Layout));
}
