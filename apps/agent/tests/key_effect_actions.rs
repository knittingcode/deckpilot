//! Key effects from actions on a simulated Stream Deck MK.2
//! (`MockBackend`, temporary data; a Stream Deck plugged into the machine
//! is never opened), end to end through the real agent
//! (`docs/key-effects.md`):
//!
//! - Run in terminal's automatic feedback (`keyFeedback`) on the key that
//!   started it: a yellow pulse while the program runs, then green, red or
//!   grey flashes, then the key's own image byte for byte;
//! - the example workflow: key → Set Key Effect (running) → Run in
//!   terminal (wait) → conditions on its status → Set Key Effect
//!   (succeeded, failed or cancelled);
//! - ownership: concurrent runs on one key, and an effect of another owner
//!   that no result clears.
//!
//! Every program is a harmless `bash -lc` fixture (`exit 0`, `exit 3`,
//! `kill -TERM $$`, `read`), a fake `bonprix` script in a temporary folder,
//! or a program that does not exist. These are not a test of a physical
//! MK.2.

// Terminal sessions do not run on Windows (`WINDOWS_SESSIONS`).
#![cfg(not(windows))]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deckpilot_core::key_effects::{
    CANCELLED_GREY, EffectLayer, EffectOwner, EffectRequest, EffectSpec, EffectTarget, FAILURE_RED,
    KeyAnchor, KeyEffects, Lifetime, Rgb, SUCCESS_GREEN,
};
use deckpilot_core::{
    ActionInstanceId, ActionParameters, BindingTarget, ControlBinding, DeviceLayout,
    ExecutionState, ModuleId, ParameterValue, Profile, Trigger, WorkflowId,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{ConnectionState, ControlId, DeviceId, Frame, models};
use deckpilot_ipc::terminal::TerminalSession;
use deckpilot_ipc::{Request, Response};
use deckpilot_modules::{key_effects, terminal};
use serde_json::json;
use support::{TIMEOUT, TempDir, TestAgent};

fn key(index: u16) -> ControlId {
    ControlId::Key { index }
}

/// The owner's System program: `/usr/bin/bash` where it is (Linux), else
/// `/bin/bash` (macOS).
fn bash() -> PathBuf {
    ["/usr/bin/bash", "/bin/bash"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .expect("bash")
}

/// A fake `bonprix` in a folder of its own: it says so and exits 0.
fn fake_bonprix(dir: &Path) -> PathBuf {
    let file = dir.join("bonprix");
    std::fs::write(&file, "#!/bin/sh\necho \"fake bonprix $*\"\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    file
}

/// Keys may start sessions of `programs`.
fn terminal_settings(programs: &[&Path]) -> (ModuleId, ActionParameters) {
    let list = programs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    (
        terminal::module_id(),
        ActionParameters::new()
            .with(terminal::ALLOW_SESSIONS, ParameterValue::Boolean(true))
            .with(terminal::ALLOWED_EXECUTABLES, ParameterValue::Text(list)),
    )
}

/// `program arguments…` as Run in terminal, with the built-in feedback or
/// without, and `completion`.
fn run_in_terminal(
    profile: &mut Profile,
    program: &Path,
    arguments: &[&str],
    feedback: bool,
    completion: Option<&str>,
) -> ActionInstanceId {
    let mut parameters = ActionParameters::new()
        .with(
            "program",
            ParameterValue::Text(program.to_string_lossy().into_owned()),
        )
        .with("arguments", ParameterValue::Text(arguments.join("\n")));
    if feedback {
        parameters = parameters.with(
            terminal::KEY_FEEDBACK,
            ParameterValue::Text(deckpilot_core::key_effects::TERMINAL_STATUS.into()),
        );
    }
    if let Some(completion) = completion {
        parameters = parameters.with(
            terminal::COMPLETION,
            ParameterValue::Choice(completion.into()),
        );
    }
    let instance = support::registry()
        .create_instance(
            &format!("Fixture {}", profile.actions.len()),
            terminal::run_id(),
            &parameters,
        )
        .unwrap();
    let id = instance.id;
    profile.actions.push(instance);
    id
}

/// Run in terminal with `keyFeedback` set to `profile` (any id).
fn run_with_profile(
    profile: &mut Profile,
    program: &Path,
    arguments: &[&str],
    feedback: &str,
) -> ActionInstanceId {
    let parameters = ActionParameters::new()
        .with(
            "program",
            ParameterValue::Text(program.to_string_lossy().into_owned()),
        )
        .with("arguments", ParameterValue::Text(arguments.join("\n")))
        .with(
            terminal::KEY_FEEDBACK,
            ParameterValue::Text(feedback.into()),
        );
    let instance = support::registry()
        .create_instance(
            &format!("Fixture {}", profile.actions.len()),
            terminal::run_id(),
            &parameters,
        )
        .unwrap();
    let id = instance.id;
    profile.actions.push(instance);
    id
}

fn set_effect(profile: &mut Profile, state: &str) -> ActionInstanceId {
    let instance = support::registry()
        .create_instance(
            &format!("Set {state}"),
            key_effects::set_id(),
            &ActionParameters::new().with(
                key_effects::params::STATE,
                ParameterValue::Choice(state.into()),
            ),
        )
        .unwrap();
    let id = instance.id;
    profile.actions.push(instance);
    id
}

/// A profile whose first page binds `keys`.
fn with_keys(mut profile: Profile, keys: &[(u16, BindingTarget)]) -> Profile {
    let mut layout = DeviceLayout::new("Main", models::stream_deck_mk2().id);
    for (index, target) in keys {
        layout.pages[0].bindings.push(ControlBinding::new(
            key(*index),
            Trigger::Press,
            target.clone(),
        ));
    }
    profile.layouts.push(layout);
    profile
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

/// The colour at the middle of the key's left edge (inside every border).
fn edge(frame: &Frame) -> [u8; 3] {
    frame.pixel(1, 36).unwrap()
}

fn yellowish([r, g, b]: [u8; 3]) -> bool {
    r > 120 && g > 100 && b < 90
}

/// Waits until `control`'s edge satisfies `wanted`.
fn sees(
    mock: &MockBackend,
    device: &DeviceId,
    control: ControlId,
    wanted: impl Fn([u8; 3]) -> bool,
    what: &str,
) {
    // Woken on every frame the device gets (not a poll), so a short flash
    // is not missed while the test thread waits.
    assert!(
        mock.wait_for(device, TIMEOUT, |frames, _| frames
            .get(&control)
            .is_some_and(|f| wanted(edge(f)))),
        "{control:?} never showed {what}"
    );
}

fn sees_colour(mock: &MockBackend, device: &DeviceId, control: ControlId, colour: Rgb) {
    sees(
        mock,
        device,
        control,
        |c| c == colour.0,
        &colour.to_string(),
    );
}

fn pulses(mock: &MockBackend, device: &DeviceId, control: ControlId) {
    sees(mock, device, control, yellowish, "a yellow pulse");
}

/// Waits until `control` shows `frame` (its own image) again.
fn restored(mock: &MockBackend, device: &DeviceId, control: ControlId, frame: &Frame) {
    assert!(
        mock.wait_for(device, TIMEOUT, |frames, _| frames.get(&control)
            == Some(frame)),
        "{control:?} did not get its own image back"
    );
}

async fn sessions(agent: &TestAgent) -> Vec<TerminalSession> {
    match agent.request(Request::ListTerminals).await.unwrap() {
        Response::TerminalSessions { sessions } => sessions,
        other => panic!("unexpected {other:?}"),
    }
}

/// Waits for the session started after the `before` first ones.
async fn new_session(agent: &TestAgent, before: usize) -> u64 {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let all = sessions(agent).await;
        if let Some(session) = all.get(before) {
            return session.id;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no new session: {all:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Types `line` and Enter into `session`.
async fn answer(agent: &TestAgent, session: u64, line: &str) {
    let mut app = agent.client().await;
    let Response::TerminalAttached { .. } = app
        .request(Request::AttachTerminal { session })
        .await
        .unwrap()
    else {
        panic!("attach")
    };
    assert_eq!(
        app.request(Request::TerminalInput {
            session,
            data: format!("{line}\r"),
        })
        .await
        .unwrap(),
        Response::Ok
    );
}

/// How many effects the agent keeps (those that ended are not counted).
fn live_effects(agent: &TestAgent) -> usize {
    agent.handle.key_effects().len()
}

/// Waits until the agent shows the key's base again, then reads it.
fn base(mock: &MockBackend, device: &DeviceId, control: ControlId) -> Frame {
    assert!(mock.wait_for(device, TIMEOUT, |frames, _| frames.contains_key(&control)));
    std::thread::sleep(Duration::from_millis(200));
    mock.frames(device)[&control].clone()
}

/// Run in terminal on its own key: off unless asked; on, the key pulses
/// while the program runs and flashes how it ended (exit 0 green; exit 3,
/// a signal and a program that does not exist red; stopped grey), then
/// shows its own image again. Logs never hold the arguments.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::too_many_lines, reason = "one scenario, key by key")]
async fn run_in_terminal_shows_its_state_on_its_key() {
    let dir = TempDir::new("deckpilot-key-feedback");
    let bash = bash();
    let bonprix = fake_bonprix(dir.path());
    let mut profile = Profile::new("Work");
    let ok = run_in_terminal(
        &mut profile,
        &bash,
        &["-lc", "read line; exit 0"],
        true,
        None,
    );
    let three = run_in_terminal(
        &mut profile,
        &bash,
        &["-lc", "read line; exit 3"],
        true,
        None,
    );
    let signal = run_in_terminal(&mut profile, &bash, &["-lc", "kill -TERM $$"], true, None);
    let missing = run_in_terminal(
        &mut profile,
        Path::new("/nonexistent/deckpilot-fixture"),
        &[],
        true,
        None,
    );
    let stopped = run_in_terminal(&mut profile, &bash, &["-lc", "read line"], true, None);
    let plain = run_in_terminal(
        &mut profile,
        &bash,
        &["-lc", "read line; exit 0"],
        false,
        None,
    );
    // The owner's case, harmlessly: a fake bonprix, waited for in a key's
    // own action (a key never waits: `wait` changes nothing here).
    let fake = run_in_terminal(
        &mut profile,
        &bonprix,
        &["start", "fr", "--allow-local-cert"],
        true,
        Some(terminal::COMPLETION_WAIT),
    );
    let profile = with_keys(
        profile,
        &[
            (1, BindingTarget::action(ok)),
            (2, BindingTarget::action(three)),
            (3, BindingTarget::action(signal)),
            (4, BindingTarget::action(missing)),
            (6, BindingTarget::action(stopped)),
            (7, BindingTarget::action(plain)),
            (8, BindingTarget::action(fake)),
        ],
    );
    let (paths, key_material) =
        support::data_dir(&dir, &profile, &[terminal_settings(&[&bash, &bonprix])]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MK2-FEEDBACK");
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;
    connected(&agent).await;
    let bases: BTreeMap<u16, Frame> = [1, 2, 3, 4, 6, 7, 8]
        .into_iter()
        .map(|i| (i, base(&mock, &device, key(i))))
        .collect();
    let mut started = 0;

    // exit 0: pulsing while it waits for its line, then green.
    mock.tap(&device, key(1));
    let session = new_session(&agent, started).await;
    started += 1;
    pulses(&mock, &device, key(1));
    answer(&agent, session, "go").await;
    sees_colour(&mock, &device, key(1), SUCCESS_GREEN);
    restored(&mock, &device, key(1), &bases[&1]);

    // exit 3: red.
    mock.tap(&device, key(2));
    let session = new_session(&agent, started).await;
    started += 1;
    pulses(&mock, &device, key(2));
    answer(&agent, session, "go").await;
    sees_colour(&mock, &device, key(2), FAILURE_RED);
    restored(&mock, &device, key(2), &bases[&2]);

    // A signal DeckPilot did not send: red.
    mock.tap(&device, key(3));
    new_session(&agent, started).await;
    started += 1;
    sees_colour(&mock, &device, key(3), FAILURE_RED);
    restored(&mock, &device, key(3), &bases[&3]);

    // A program that does not exist never starts: red, no session.
    mock.tap(&device, key(4));
    sees_colour(&mock, &device, key(4), FAILURE_RED);
    restored(&mock, &device, key(4), &bases[&4]);
    assert_eq!(sessions(&agent).await.len(), started);

    // Stopped by the user (Terminals › Stop): grey.
    mock.tap(&device, key(6));
    let session = new_session(&agent, started).await;
    started += 1;
    pulses(&mock, &device, key(6));
    assert_eq!(
        agent
            .request(Request::TerminateTerminal { session })
            .await
            .unwrap(),
        Response::Ok
    );
    sees_colour(&mock, &device, key(6), CANCELLED_GREY);
    restored(&mock, &device, key(6), &bases[&6]);

    // The fake bonprix exits 0 at once: green.
    mock.tap(&device, key(8));
    new_session(&agent, started).await;
    started += 1;
    sees_colour(&mock, &device, key(8), SUCCESS_GREEN);
    restored(&mock, &device, key(8), &bases[&8]);

    // Without keyFeedback (every action saved before it existed): the key
    // keeps its own look while the program runs.
    let writes = mock.control_writes(&device).get(&key(7)).copied();
    mock.tap(&device, key(7));
    let session = new_session(&agent, started).await;
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(mock.control_writes(&device).get(&key(7)).copied(), writes);
    answer(&agent, session, "go").await;

    // Everything ended: no effect is left.
    let deadline = Instant::now() + TIMEOUT;
    while live_effects(&agent) != 0 {
        assert!(Instant::now() < deadline, "effects left");
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = support::agent_log::test_log();
    for argument in ["read line", "kill -TERM", "--allow-local-cert"] {
        assert!(!log.contains(argument), "{argument} logged:\n{log}");
    }
    agent.shutdown().await;
}

/// The example graph, with existing condition nodes only:
/// key → Set Key Effect (running) → Run in terminal (wait) → succeeded →
/// Set (succeeded); otherwise status = cancelled → Set (cancelled), else
/// Set (failed). The code the program exits with is the line typed.
fn example(profile: &mut Profile, bash: &Path) -> WorkflowId {
    let running = set_effect(profile, "running");
    let succeeded = set_effect(profile, "succeeded");
    let failed = set_effect(profile, "failed");
    let cancelled = set_effect(profile, "cancelled");
    let run = run_in_terminal(
        profile,
        bash,
        &["-lc", "read line; exit \"$line\""],
        false,
        Some(terminal::COMPLETION_WAIT),
    );
    let workflow = support::graph_workflow(
        "Start with status",
        support::graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "running", "type": "action", "action": running},
                {"id": "run", "type": "action", "action": run},
                {"id": "succeeded", "type": "action", "action": succeeded},
                {"id": "was_cancelled", "type": "condition", "predicate": {"type": "equals",
                    "reference": {"node": "run", "output": "status"}, "value": "cancelled"}},
                {"id": "cancelled", "type": "action", "action": cancelled},
                {"id": "failed", "type": "action", "action": failed},
            ]),
            &json!([
                {"from": "start", "to": "running"},
                {"from": "running", "to": "run"},
                {"from": "run", "to": "succeeded"},
                {"from": "run", "port": "error", "to": "was_cancelled"},
                {"from": "was_cancelled", "port": "true", "to": "cancelled"},
                {"from": "was_cancelled", "port": "false", "to": "failed"},
            ]),
        ),
    );
    let id = workflow.id;
    profile.workflows.push(workflow);
    id
}

/// The example graph started from a key: the key pulses while the program
/// runs; the branch the real result takes shows its effect; the run ends
/// and the key shows its own image again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_example_workflow_branches_on_the_real_terminal_result() {
    let dir = TempDir::new("deckpilot-key-effects-example");
    let bash = bash();
    let mut profile = Profile::new("Work");
    let workflow = example(&mut profile, &bash);
    let profile = with_keys(profile, &[(1, BindingTarget::Workflow { workflow })]);
    let (paths, key_material) = support::data_dir(&dir, &profile, &[terminal_settings(&[&bash])]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MK2-EXAMPLE");
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;
    connected(&agent).await;
    let own = base(&mock, &device, key(1));

    for (started, (line, colour, branch)) in [
        (Some("0"), SUCCESS_GREEN, "succeeded"),
        (Some("3"), FAILURE_RED, "failed"),
        (None, CANCELLED_GREY, "cancelled"),
    ]
    .into_iter()
    .enumerate()
    {
        mock.tap(&device, key(1));
        let session = new_session(&agent, started).await;
        pulses(&mock, &device, key(1));
        match line {
            Some(line) => answer(&agent, session, line).await,
            None => {
                agent
                    .request(Request::TerminateTerminal { session })
                    .await
                    .unwrap();
            }
        }
        let runs = agent
            .wait_for_runs(workflow, |runs| {
                runs.len() == started + 1
                    && runs.iter().all(|r| {
                        !matches!(r.state, ExecutionState::Running | ExecutionState::Waiting)
                    })
            })
            .await;
        let record = agent.execution(runs[0].id).await;
        assert_eq!(
            record.summary.state,
            ExecutionState::Succeeded,
            "{record:#?}"
        );
        let took = |id: &str| {
            record.nodes.iter().any(|n| {
                n.node.as_str() == id && n.status == deckpilot_core::graph::NodeStatus::Succeeded
            })
        };
        assert!(took(branch), "{branch}: {record:#?}");
        sees_colour(&mock, &device, key(1), colour);
        for other in ["succeeded", "failed", "cancelled"] {
            assert_eq!(took(other), other == branch, "{other}: {record:#?}");
        }
        restored(&mock, &device, key(1), &own);
    }
    // The last flash ends by itself; then nothing is left.
    let deadline = Instant::now() + TIMEOUT;
    while live_effects(&agent) != 0 {
        assert!(Instant::now() < deadline, "effects left");
        std::thread::sleep(Duration::from_millis(20));
    }
    restored(&mock, &device, key(1), &own);
    agent.shutdown().await;
}

/// Two sessions started by the same key, and a lasting effect of another
/// owner on it: the older session's red flash shows over the newer one's
/// pulse, which then goes on; the newer one's green flash ends; the other
/// owner's border is still there, never cleared by a result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn results_never_clear_effects_of_other_owners() {
    let dir = TempDir::new("deckpilot-key-effects-owners");
    let bash = bash();
    let mut profile = Profile::new("Work");
    let action = run_in_terminal(
        &mut profile,
        &bash,
        &["-lc", "read line; exit \"$line\""],
        true,
        None,
    );
    let profile = with_keys(profile, &[(1, BindingTarget::action(action))]);
    let (layout, page) = (profile.layouts[0].id, profile.layouts[0].pages[0].id);
    let (paths, key_material) = support::data_dir(&dir, &profile, &[terminal_settings(&[&bash])]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MK2-OWNERS");
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;
    connected(&agent).await;
    let own = base(&mock, &device, key(1));

    // Another owner's lasting blue border, on the status layer.
    let blue = Rgb([0x1d, 0x63, 0xed]);
    let effects = agent.handle.key_effects().with_trigger(Some(KeyAnchor {
        device: device.clone(),
        layout,
        page,
        control: key(1),
    }));
    let other = EffectOwner::Plugin {
        plugin: "acme.status".into(),
        execution: None,
    };
    effects
        .set(EffectRequest {
            owner: other.clone(),
            target: EffectTarget::Trigger,
            spec: EffectSpec::solid(blue),
            layer: EffectLayer::Status,
            lifetime: Lifetime::Persistent {
                timeout_ms: 600_000,
            },
        })
        .unwrap();
    sees_colour(&mock, &device, key(1), blue);

    mock.tap(&device, key(1));
    let older = new_session(&agent, 0).await;
    mock.tap(&device, key(1));
    let newer = new_session(&agent, 1).await;
    pulses(&mock, &device, key(1));

    answer(&agent, older, "3").await;
    sees_colour(&mock, &device, key(1), FAILURE_RED);
    // The newer session still runs: its pulse comes back.
    pulses(&mock, &device, key(1));

    answer(&agent, newer, "0").await;
    sees_colour(&mock, &device, key(1), SUCCESS_GREEN);
    // Both sessions are over; the other owner's border remains.
    sees_colour(&mock, &device, key(1), blue);
    let deadline = Instant::now() + TIMEOUT;
    while live_effects(&agent) != 1 {
        assert!(
            Instant::now() < deadline,
            "{} effects",
            live_effects(&agent)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    sees_colour(&mock, &device, key(1), blue);

    // Its owner ends: a persistent effect stays until cleared.
    effects.end(&other);
    assert_eq!(
        effects.clear(&other, None, deckpilot_core::key_effects::ClearScope::Owner),
        Ok(1)
    );
    restored(&mock, &device, key(1), &own);
    assert_eq!(live_effects(&agent), 0);
    agent.shutdown().await;
}

/// A key appearance profile of the user's own, saved in the agent, works
/// by its id: Run in terminal's feedback and Set Key Effect show its
/// effects. A profile id nothing was saved under shows nothing on Run in
/// terminal (the program runs as always) and fails Set Key Effect clearly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_custom_profile_is_used_by_its_id() {
    use deckpilot_core::key_effects::EffectProfile;
    let dir = TempDir::new("deckpilot-key-effects-custom");
    let bash = bash();
    let custom = "0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a";
    let missing = "5d1a6b7c-8e9f-4a0b-9c1d-2e3f4a5b6c7d";
    let violet = Rgb([0x7c, 0x3a, 0xed]);
    let mut profile = Profile::new("Work");
    let mine = run_with_profile(&mut profile, &bash, &["-lc", "exit 0"], custom);
    let gone = run_with_profile(&mut profile, &bash, &["-lc", "exit 0"], missing);
    let set_missing = {
        let instance = support::registry()
            .create_instance(
                "Set missing",
                key_effects::set_id(),
                &ActionParameters::new()
                    .with(
                        key_effects::params::STATE,
                        ParameterValue::Choice("succeeded".into()),
                    )
                    .with(
                        key_effects::params::PROFILE,
                        ParameterValue::Text(missing.into()),
                    ),
            )
            .unwrap();
        let id = instance.id;
        profile.actions.push(instance);
        id
    };
    let profile = with_keys(
        profile,
        &[
            (1, BindingTarget::action(mine)),
            (2, BindingTarget::action(gone)),
        ],
    );
    let (paths, key_material) = support::data_dir(&dir, &profile, &[terminal_settings(&[&bash])]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MK2-CUSTOM");
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;
    connected(&agent).await;
    let own = base(&mock, &device, key(1));
    let writes = || mock.control_writes(&device).get(&key(2)).copied();
    let _ = base(&mock, &device, key(2));

    // The user saves a profile of their own: violet flashes on success.
    let mut deploy = EffectProfile::terminal_status();
    deploy.id = custom.parse().unwrap();
    deploy.name = "Deploy".into();
    // Long flashes: a busy runner can let a default 120 ms flash go by
    // between two frames the test sees (PR #667's macOS run).
    let mut flash = deckpilot_core::key_effects::EffectSpec::flash(violet, 3);
    let deckpilot_core::key_effects::EffectSpec::Flash { on_ms, .. } = &mut flash else {
        unreachable!("flash() makes a Flash")
    };
    *on_ms = 1_000;
    deploy.succeeded = Some(flash);
    assert!(matches!(
        agent
            .request(Request::SaveEffectProfile {
                profile: Box::new(deploy),
                expected_revision: None,
            })
            .await
            .unwrap(),
        Response::EffectProfile { .. }
    ));
    mock.tap(&device, key(1));
    new_session(&agent, 0).await;
    sees_colour(&mock, &device, key(1), violet);
    restored(&mock, &device, key(1), &own);

    // An id with no profile: the program runs, the key keeps its look.
    let before = writes();
    mock.tap(&device, key(2));
    new_session(&agent, 1).await;
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(writes(), before, "no feedback without its profile");

    // Set Key Effect naming it fails with its stable code.
    let Response::ActionResult { result } = agent
        .request(Request::RunAction {
            action: set_missing,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        result.code.as_deref(),
        Some("effect-profile-unknown"),
        "{result:?}"
    );
    agent.shutdown().await;
}

/// What actions resolve profile ids from follows the store: a profile
/// saved is there, one deleted is gone, and profiles an import (or a
/// restore) wrote to the store are there once the configuration is
/// reloaded, as the app asks after an import.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_profiles_actions_see_follow_saves_deletes_and_imports() {
    use deckpilot_core::key_effects::{EffectProfile, EffectProfileId};
    let dir = TempDir::new("deckpilot-key-effects-profile-copy");
    let profile = Profile::new("Work");
    let (paths, key_material) = support::data_dir(&dir, &profile, &[]);
    let agent = TestAgent::start_unlocked(&paths, &key_material, &MockBackend::new(), None).await;
    let custom = |id: &str, name: &str| {
        let mut profile = EffectProfile::terminal_status();
        profile.id = id.parse().unwrap();
        profile.name = name.into();
        profile
    };
    let saved = custom("0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a", "Deploy");
    let id: EffectProfileId = saved.id.clone();
    assert_eq!(agent.handle.stored_effect_profile(&id), None);

    assert!(matches!(
        agent
            .request(Request::SaveEffectProfile {
                profile: Box::new(saved.clone()),
                expected_revision: None,
            })
            .await
            .unwrap(),
        Response::EffectProfile { .. }
    ));
    assert_eq!(agent.handle.stored_effect_profile(&id), Some(saved));

    assert_eq!(
        agent
            .request(Request::DeleteEffectProfile { id: id.clone() })
            .await
            .unwrap(),
        Response::Ok
    );
    assert_eq!(agent.handle.stored_effect_profile(&id), None);

    // An import writes to the store, then the app asks for a reload.
    let imported = custom("5d1a6b7c-8e9f-4a0b-9c1d-2e3f4a5b6c7d", "Imported");
    agent.store().save_effect_profile(&imported, None).unwrap();
    assert_eq!(agent.handle.stored_effect_profile(&imported.id), None);
    agent.request(Request::ReloadConfiguration).await.unwrap();
    assert_eq!(
        agent.handle.stored_effect_profile(&imported.id),
        Some(imported)
    );
    agent.shutdown().await;
}
