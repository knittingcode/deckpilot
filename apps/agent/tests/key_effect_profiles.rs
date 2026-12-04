//! Key effect profiles and the device mirror over IPC (protocol 28,
//! `docs/key-effects.md`), on a simulated Stream Deck MK.2 with temporary
//! data: profiles are listed, created, renamed and deleted through the
//! agent with stable refusal reasons; a desktop connection that watches a
//! page gets the effect on each of its keys, and every change, and a
//! client of protocol 27 cannot ask for any of it.
//!
//! These are not a test of a physical MK.2.

mod support;

use std::time::Duration;

use deckpilot_core::key_effects::{
    ClearScope, EffectLayer, EffectOwner, EffectProfile, EffectProfileId, EffectRequest,
    EffectSpec, EffectTarget, KeyAnchor, KeyEffects, Lifetime, RUNNING_YELLOW, SUCCESS_GREEN,
};
use deckpilot_core::{
    ActionParameters, BindingTarget, ControlBinding, DeviceLayout, ExecutionId, ParameterValue,
    Profile, Trigger, WorkflowId,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{ConnectionState, ControlId, models};
use deckpilot_ipc::key_effects::EffectLayerName;
use deckpilot_ipc::{
    AgentClient, ClientError, ClientKind, ErrorCode, Request, Response, ServerMessage,
};
use deckpilot_modules::general;
use support::{TIMEOUT, TempDir, TestAgent};

fn key(index: u16) -> ControlId {
    ControlId::Key { index }
}

fn profile() -> Profile {
    let mut profile = Profile::new("Work");
    let action = support::registry()
        .create_instance(
            "Deploy",
            general::log_id(),
            &ActionParameters::new().with("message", ParameterValue::Text("x".into())),
        )
        .unwrap();
    let mut layout = DeviceLayout::new("Main", models::stream_deck_mk2().id);
    layout.pages[0].bindings.push(ControlBinding::new(
        key(1),
        Trigger::Press,
        BindingTarget::action(action.id),
    ));
    profile.actions.push(action);
    profile.layouts.push(layout);
    profile
}

fn custom(name: &str) -> EffectProfile {
    EffectProfile {
        id: EffectProfileId::new_custom(),
        name: name.into(),
        running: Some(EffectSpec::pulse(RUNNING_YELLOW)),
        succeeded: Some(EffectSpec::flash(SUCCESS_GREEN, 3)),
        failed: None,
        cancelled: None,
    }
}

fn reason(error: ClientError) -> String {
    match error {
        ClientError::Agent(error) => error.reason.unwrap_or_default(),
        other => panic!("{other}"),
    }
}

async fn list(agent: &TestAgent) -> Vec<deckpilot_core::key_effects::EffectProfileEntry> {
    match agent.request(Request::ListEffectProfiles).await.unwrap() {
        Response::EffectProfiles { profiles } => profiles,
        other => panic!("{other:?}"),
    }
}

async fn save(
    agent: &TestAgent,
    profile: &EffectProfile,
    expected_revision: Option<u32>,
) -> Result<deckpilot_core::key_effects::EffectProfileEntry, ClientError> {
    agent
        .request(Request::SaveEffectProfile {
            profile: Box::new(profile.clone()),
            expected_revision,
        })
        .await
        .map(|response| match response {
            Response::EffectProfile { profile } => *profile,
            other => panic!("{other:?}"),
        })
}

async fn connected(agent: &TestAgent) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let status = agent.status().await;
        if status
            .devices
            .iter()
            .any(|d| d.state == ConnectionState::Connected && d.page.is_some())
        {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{status:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profiles_are_managed_through_the_agent() {
    let dir = TempDir::new("deckpilot-effect-profiles");
    let (paths, key_material) = support::data_dir(&dir, &profile(), &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;

    let all = list(&agent).await;
    assert_eq!(all.len(), 1);
    assert!(all[0].builtin);
    assert_eq!(all[0].profile.id, EffectProfileId::terminal_status());

    let build = custom("Build");
    let saved = save(&agent, &build, None).await.unwrap();
    assert_eq!(saved.revision, 1);
    let renamed = EffectProfile {
        name: "Deploy".into(),
        ..build.clone()
    };
    assert_eq!(save(&agent, &renamed, Some(1)).await.unwrap().revision, 2);
    // Another window's save from revision 1: refused, never overwritten.
    assert_eq!(
        reason(save(&agent, &renamed, Some(1)).await.unwrap_err()),
        "effectProfile.revision"
    );
    assert_eq!(
        reason(save(&agent, &custom("deploy"), None).await.unwrap_err()),
        "effectProfile.nameTaken"
    );
    // Out of the engine's bounds: refused by the client before sending.
    let mut bad = custom("Bad");
    bad.succeeded = Some(EffectSpec::flash(SUCCESS_GREEN, 11));
    assert!(save(&agent, &bad, None).await.is_err());
    // A built-in one cannot be changed or deleted.
    assert_eq!(
        reason(
            agent
                .request(Request::DeleteEffectProfile {
                    id: EffectProfileId::terminal_status()
                })
                .await
                .unwrap_err()
        ),
        "effectProfile.builtin"
    );
    let names: Vec<String> = list(&agent)
        .await
        .into_iter()
        .map(|p| p.profile.name)
        .collect();
    assert_eq!(names, ["Terminal status", "Deploy"]);
    agent
        .request(Request::DeleteEffectProfile {
            id: build.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(list(&agent).await.len(), 1);
    let error = agent
        .request(Request::DeleteEffectProfile { id: build.id })
        .await
        .unwrap_err();
    assert!(matches!(&error, ClientError::Agent(e) if e.code == ErrorCode::NotFound));
    assert_eq!(reason(error), "effectProfile.unknown");

    // A client of protocol 27 cannot ask (refused locally; the agent would
    // refuse it too).
    let mut old = AgentClient::connect_with_protocol(&paths, ClientKind::Desktop, 27)
        .await
        .unwrap();
    assert!(matches!(
        old.request(Request::ListEffectProfiles).await,
        Err(ClientError::Unsupported { needs: 28, .. })
    ));
    // Sent anyway on a protocol 27 connection, the agent refuses each one
    // before it is handled.
    for request in [
        Request::ListEffectProfiles,
        Request::SaveEffectProfile {
            profile: Box::new(custom("Sneaked in")),
            expected_revision: None,
        },
        Request::DeleteEffectProfile {
            id: EffectProfileId::new_custom(),
        },
    ] {
        let name = request.name();
        match on_protocol_27(&paths, request).await {
            ServerMessage::Error { error, .. } => {
                assert_eq!(error.code, ErrorCode::Unsupported, "{name}: {error:?}");
                assert!(
                    error.message.contains("needs protocol 28"),
                    "{name}: {error:?}"
                );
            }
            other => panic!("{name}: {other:?}"),
        }
    }
    assert_eq!(list(&agent).await.len(), 1, "nothing was saved");
    agent.shutdown().await;
}

/// Sends `request` on a raw protocol 27 connection, past the client's own
/// check, and returns the agent's answer.
async fn on_protocol_27(paths: &deckpilot_ipc::AgentPaths, request: Request) -> ServerMessage {
    use deckpilot_ipc::framing::{read_message, write_message};
    use deckpilot_ipc::{ClientMessage, SharedStream, token};
    let stream = SharedStream::new(paths.endpoint().connect().await.unwrap());
    let mut reader = tokio::io::BufReader::new(stream.clone());
    let mut writer = stream;
    let hello = ClientMessage::Hello {
        protocol: 27,
        token: token::read(&paths.token_file).unwrap(),
        client: ClientKind::Desktop,
    };
    write_message(&mut writer, &hello).await.unwrap();
    let welcome: ServerMessage = read_message(&mut reader).await.unwrap().unwrap();
    assert!(
        matches!(welcome, ServerMessage::Welcome { protocol: 28, .. }),
        "{welcome:?}"
    );
    write_message(&mut writer, &ClientMessage::Request { id: 1, request })
        .await
        .unwrap();
    read_message(&mut reader).await.unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watched_page_gets_its_key_effects_and_every_change() {
    let dir = TempDir::new("deckpilot-effect-mirror");
    let profile = profile();
    let (layout, home) = (profile.layouts[0].id, profile.layouts[0].pages[0].id);
    let (paths, key_material) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MK2-MIRROR");
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;
    connected(&agent).await;

    let mut client = agent.client().await;
    let now = client
        .watch_key_effects(device.clone(), layout, home)
        .await
        .unwrap();
    assert_eq!(now.len(), 0);

    let anchor = KeyAnchor {
        device: device.clone(),
        layout,
        page: home,
        control: key(1),
    };
    let effects = agent.handle.key_effects().with_trigger(Some(anchor));
    let owner = EffectOwner::Execution(ExecutionId::new());
    effects.begin(&owner, Some(WorkflowId::new()));
    effects
        .set(EffectRequest {
            owner: owner.clone(),
            target: EffectTarget::Trigger,
            spec: EffectSpec::pulse(RUNNING_YELLOW),
            layer: EffectLayer::Activity,
            lifetime: Lifetime::Scoped,
        })
        .unwrap();
    let update = tokio::time::timeout(TIMEOUT, client.next_key_effects())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (update.device, update.layout, update.page),
        (device.clone(), layout, home)
    );
    assert_eq!(update.effects.len(), 1);
    let entry = &update.effects[0];
    assert_eq!(entry.control, key(1));
    assert_eq!(entry.layer, EffectLayerName::Activity);
    assert_eq!(entry.spec, EffectSpec::pulse(RUNNING_YELLOW));
    assert_eq!(entry.ends_ms, None);
    assert!(entry.instance.starts_with("fx-"));
    // Only the spec, its clock and ids: nothing of a run.
    let wire = serde_json::to_value(entry).unwrap();
    let fields: Vec<&String> = wire.as_object().unwrap().keys().collect();
    assert_eq!(
        fields,
        ["control", "elapsedMs", "instance", "layer", "spec"]
    );

    // A newly opened watch of the same page sees it at once, with time
    // gone by.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut second = agent.client().await;
    let shown = second
        .watch_key_effects(device.clone(), layout, home)
        .await
        .unwrap();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].elapsed_ms >= 50, "{}", shown[0].elapsed_ms);

    // Cleared: the list is empty again.
    assert_eq!(effects.clear(&owner, None, ClearScope::Owner), Ok(1));
    let update = tokio::time::timeout(TIMEOUT, client.next_key_effects())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(update.effects.len(), 0);

    // Only the configuration app mirrors a device.
    let mut other = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    let refused = other
        .watch_key_effects(device, layout, home)
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, ClientError::Agent(e) if e.code == ErrorCode::Unauthorized),
        "{refused:?}"
    );
    agent.shutdown().await;
}
