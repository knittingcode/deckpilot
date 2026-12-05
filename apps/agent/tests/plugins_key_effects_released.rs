//! The released Key Effects plugin (`deckpilot.key-effects` 0.1.0) as the
//! release bundles it: the signed artifact `plugins/first-party/artifacts.json`
//! locks, verified with the pinned publisher keys and unpacked
//! (`support/official.rs`), class `default` (`bundled.json`), with its own
//! module, through the real agent, the real sandboxed host and a simulated
//! Stream Deck MK.2 (`--mock-devices mk2`; feature `plugins`).
//!
//! * `a_fresh_install_waits_for_consent_then_shows_the_effect_on_the_trigger_key`:
//!   a fresh install seeds it disabled, its one permission, `keyEffects`
//!   with scope `layout` (medium tier), not granted, listed `disabled` by
//!   the catalog; its actions do not run, a restart does not enable it, and
//!   enabling without consent is refused. With the user's consent a key's
//!   workflow (Set key effect, preset `running`, on the key that started
//!   it) puts the running pulse on that key of the simulated MK.2, as the
//!   app's device mirror sees it, and the effect ends with the run.
#![cfg(feature = "plugins")]

#[path = "support/first_party.rs"]
mod first_party;
mod support;

use std::time::{Duration, Instant};

use deckpilot_core::key_effects::{EffectSpec, RUNNING_YELLOW};
use deckpilot_core::{
    BindingTarget, ControlBinding, DeviceLayout, ExecutionState, LayoutId, PageId, ParameterValue,
    Profile, Trigger, WorkflowId,
};
use deckpilot_device::{ControlId, ControlInput, DeviceId};
use deckpilot_ipc::key_effects::KeyEffectEntry;
use deckpilot_ipc::plugins::{
    BundledClass, BundledStatus, PermissionStatus, PermissionTier, PluginState, reason,
};
use deckpilot_ipc::{AgentClient, ClientError, ClientKind, Request, Response};
use deckpilot_plugin_bundled::BundleClass;
use first_party::{Env, FirstParty};
use serde_json::json;

const KEY_EFFECTS: FirstParty = FirstParty {
    id: "deckpilot.key-effects",
    released: "default",
};

/// How long the key's workflow runs after it set the effect.
const RUN_MS: u32 = 1_500;

struct Fixture {
    env: Env,
    workflow: WorkflowId,
    layout: LayoutId,
    page: PageId,
}

/// A fresh install bundling the released Key Effects, with a profile whose
/// MK.2 layout binds key 0 to a workflow: Set key effect (running, on the
/// key that started it), then a wait of [`RUN_MS`].
fn fixture(name: &str) -> Fixture {
    let mut profile = Profile::new("Work");
    let set = first_party::instance(
        &mut profile,
        KEY_EFFECTS.id,
        "set-effect",
        &[
            ("preset", ParameterValue::Choice("running".into())),
            ("target", ParameterValue::Choice("trigger".into())),
        ],
    );
    let workflow = support::graph_workflow(
        "Shows how it goes",
        support::graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "set", "type": "action", "action": set},
                {"id": "wait", "type": "delay", "ms": RUN_MS},
            ]),
            &json!([
                {"from": "start", "to": "set"},
                {"from": "set", "to": "wait"},
            ]),
        ),
    );
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    let mut layout = DeviceLayout::new("Main", deckpilot_device::models::stream_deck_mk2().id);
    layout.pages[0].bindings.push(ControlBinding::new(
        ControlId::Key { index: 0 },
        Trigger::Press,
        BindingTarget::Workflow {
            workflow: workflow_id,
        },
    ));
    let (layout_id, page) = (layout.id, layout.pages[0].id);
    profile.layouts.push(layout);
    let mut env = Env::new(
        name,
        KEY_EFFECTS,
        BundleClass::Default,
        Some((&profile, None)),
        None,
    );
    env.extra_args = vec!["--mock-devices", "mk2"];
    Fixture {
        env,
        workflow: workflow_id,
        layout: layout_id,
        page,
    }
}

/// The simulated MK.2 once it shows a page.
async fn device(agent: &first_party::Agent) -> DeviceId {
    let deadline = Instant::now() + first_party::SETTLE;
    loop {
        let Response::Status { status } = agent.ok(Request::GetStatus).await else {
            panic!("status")
        };
        if let Some(device) = status.devices.iter().find(|d| d.page.is_some()) {
            return device.id.clone();
        }
        assert!(Instant::now() < deadline, "no device\n{}", agent.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn tap(agent: &first_party::Agent, device: &DeviceId, index: u16) {
    for input in [ControlInput::Press, ControlInput::Release] {
        agent
            .ok(Request::SimulateInput {
                device: device.clone(),
                control: ControlId::Key { index },
                input,
            })
            .await;
    }
}

/// The runs of `workflow`, once there are `count` and none is running.
async fn runs(
    agent: &first_party::Agent,
    workflow: WorkflowId,
    count: usize,
) -> Vec<ExecutionState> {
    let deadline = Instant::now() + first_party::SETTLE;
    loop {
        let Response::Executions { executions } = agent
            .ok(Request::ListExecutions {
                workflow: Some(workflow),
                limit: None,
            })
            .await
        else {
            panic!("executions")
        };
        if executions.len() == count
            && executions
                .iter()
                .all(|r| r.state != ExecutionState::Running)
        {
            return executions.iter().map(|r| r.state).collect();
        }
        assert!(
            executions.len() <= count && Instant::now() < deadline,
            "{executions:#?}\n{}",
            agent.log()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The next `keyEffects` message of the mirror's watch.
async fn next_effects(mirror: &mut AgentClient) -> Vec<KeyEffectEntry> {
    tokio::time::timeout(support::TIMEOUT, mirror.next_key_effects())
        .await
        .expect("a keyEffects message in time")
        .unwrap()
        .effects
}

/// Seeded by the fresh install (class `default`), never enabled, and
/// nothing of it runs: its `keyEffects` permission (scope `layout`) is
/// medium tier.
async fn waits_for_consent(agent: &first_party::Agent, released: &str, start: u32) {
    let seeded = agent.seeded().await;
    assert_eq!(seeded.state, PluginState::Disabled, "start {start}");
    assert_eq!(seeded.version, released);
    let details = agent.details().await;
    let permissions: Vec<(&str, PermissionTier, PermissionStatus)> = details
        .permissions
        .iter()
        .map(|p| (p.key.as_str(), p.tier, p.status))
        .collect();
    assert_eq!(
        permissions,
        [(
            "keyEffects",
            PermissionTier::Medium,
            PermissionStatus::NotGranted
        )],
        "only the low tier is derived at install: {details:?}"
    );
    let Response::BundledPlugins { plugins } = agent.ok(Request::ListBundledPlugins).await else {
        panic!("bundled plugins expected");
    };
    let entry = plugins
        .iter()
        .find(|p| p.id == KEY_EFFECTS.id)
        .unwrap_or_else(|| panic!("{plugins:?}"));
    assert_eq!(entry.class, BundledClass::Default, "{entry:?}");
    assert_eq!(entry.status, BundledStatus::Disabled, "{entry:?}");
    assert_eq!(entry.installed_version.as_deref(), Some(released));

    // Its actions do not run before consent.
    match agent
        .request(Request::InvokePluginAction {
            plugin: KEY_EFFECTS.id.into(),
            action: "set-effect".into(),
            params: serde_json::from_value(json!({ "preset": "running" })).unwrap(),
        })
        .await
    {
        Err(ClientError::Agent(e)) => {
            assert!(e.message.contains("not enabled"), "{e:?}");
        }
        other => panic!("a disabled plugin must not run: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_install_waits_for_consent_then_shows_the_effect_on_the_trigger_key() {
    let f = fixture("plugins-key-effects-released");
    let released = support::official::locked_version(KEY_EFFECTS.id);

    for start in 0..2 {
        let agent = f.env.start().await;
        waits_for_consent(&agent, &released, start).await;
        agent.stop().await;
    }

    let agent = f.env.start().await;
    // Enabling without consent to its permission is refused.
    match agent
        .request(Request::EnablePlugin {
            plugin: KEY_EFFECTS.id.into(),
            consent: Vec::new(),
        })
        .await
    {
        Err(ClientError::Agent(e)) => {
            assert_eq!(e.reason.as_deref(), Some(reason::CONSENT_REQUIRED), "{e:?}");
            assert!(e.message.contains("keyEffects"), "{e:?}");
        }
        other => panic!("enabling without consent must be refused: {other:?}"),
    }
    assert_eq!(agent.summary().await.unwrap().state, PluginState::Disabled);

    // With the user's consent: granted, enabled.
    assert_eq!(agent.enable().await, ["keyEffects"]);
    let details = agent.details().await;
    assert_eq!(
        details.permissions[0].status,
        PermissionStatus::Granted,
        "{details:?}"
    );

    // The app's device mirror watches the page of the simulated MK.2.
    let device = device(&agent).await;
    agent.client().await;
    let mut mirror = AgentClient::connect(&f.env.paths, ClientKind::Desktop)
        .await
        .unwrap();
    let now = mirror
        .watch_key_effects(device.clone(), f.layout, f.page)
        .await
        .unwrap();
    assert!(now.is_empty(), "{now:?}");

    // The key's workflow sets the running pulse on the key that started it.
    tap(&agent, &device, 0).await;
    let shown = loop {
        let effects = next_effects(&mut mirror).await;
        if !effects.is_empty() {
            break effects;
        }
    };
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].control, ControlId::Key { index: 0 }, "{shown:?}");
    assert!(
        matches!(shown[0].spec, EffectSpec::Pulse { color, .. } if color == RUNNING_YELLOW),
        "{shown:?}"
    );

    // It ends with the run: the key shows no effect, and the run succeeded
    // with the effect's id as Set key effect's output.
    let deadline = Instant::now() + first_party::SETTLE;
    loop {
        if next_effects(&mut mirror).await.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "the effect outlived its run");
    }
    assert_eq!(
        runs(&agent, f.workflow, 1).await,
        [ExecutionState::Succeeded]
    );
    let Response::Executions { executions } = agent
        .ok(Request::ListExecutions {
            workflow: Some(f.workflow),
            limit: None,
        })
        .await
    else {
        panic!("executions")
    };
    let record = agent.finished(executions[0].id).await;
    let set = first_party::node(&record, "set");
    assert_eq!(
        set.output.get("instance"),
        Some(&shown[0].instance),
        "{set:?}"
    );
    let effects = mirror
        .watch_key_effects(device, f.layout, f.page)
        .await
        .unwrap();
    assert!(effects.is_empty(), "{effects:?}");
    agent.stop().await;
}
