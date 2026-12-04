//! Key effects on a simulated Stream Deck MK.2 (`MockBackend`, temporary
//! data; a Stream Deck plugged into the machine is never opened), set
//! through the agent's in-process handle as actions will
//! (`docs/key-effects.md`): only the effected key is redrawn; a page
//! switch, locking and disconnecting hide the effect; going back and
//! reconnecting show it again; clearing it, its owner ending or its end
//! restores the key's own image byte for byte; nothing survives a restart.
//!
//! These are not a test of a physical MK.2.

mod support;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deckpilot_core::key_effects::{
    ClearScope, EffectLayer, EffectOwner, EffectRequest, EffectSpec, EffectTarget, KeyAnchor,
    KeyEffects, Lifetime, RUNNING_YELLOW, SUCCESS_GREEN,
};
use deckpilot_core::{
    ActionParameters, BindingTarget, ControlBinding, DeviceLayout, ExecutionId, LayoutPage,
    ParameterValue, Profile,
};
use deckpilot_core::{Trigger, WorkflowId};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{
    ConnectionState, ControlId, ControlInput, DeviceBackend, DeviceError, DeviceHandle, DeviceId,
    DiscoveredDevice, Frame, models,
};
use deckpilot_ipc::Request;
use deckpilot_modules::general;
use support::{TIMEOUT, TempDir, TestAgent};

fn key(index: u16) -> ControlId {
    ControlId::Key { index }
}

fn log_action(profile: &mut Profile, name: &str) -> BindingTarget {
    let action = support::registry()
        .create_instance(
            name,
            general::log_id(),
            &ActionParameters::new().with("message", ParameterValue::Text(name.into())),
        )
        .unwrap();
    let target = BindingTarget::action(action.id);
    profile.actions.push(action);
    target
}

/// Home: keys 1 and 2 run actions, key 5 opens a folder whose key 4 is
/// plain (key 0 becomes its automatic Back).
fn profile() -> Profile {
    let mut profile = Profile::new("Work");
    let deploy = log_action(&mut profile, "Deploy");
    let mail = log_action(&mut profile, "Mail");
    let inside = log_action(&mut profile, "Inside");
    let mut layout = DeviceLayout::new("Main", models::stream_deck_mk2().id);
    let mut folder = LayoutPage::new("Folder");
    folder
        .bindings
        .push(ControlBinding::new(key(4), Trigger::Press, inside));
    layout.pages[0].bindings.extend([
        ControlBinding::new(key(1), Trigger::Press, deploy),
        ControlBinding::new(key(2), Trigger::Press, mail),
        ControlBinding::new(
            key(5),
            Trigger::Press,
            BindingTarget::OpenPage { page: folder.id },
        ),
    ]);
    layout.pages.push(folder);
    profile.layouts.push(layout);
    profile
}

/// Every image the agent sent, in order: what the device was shown, not
/// only its last state.
type Sent = Arc<Mutex<Vec<(ControlId, Frame)>>>;

/// The mock devices, with every image written recorded in [`Sent`].
struct Recording {
    mock: MockBackend,
    sent: Sent,
}

struct RecordingHandle {
    inner: Box<dyn DeviceHandle>,
    sent: Sent,
}

impl DeviceBackend for Recording {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn discover(&mut self) -> Result<Vec<DiscoveredDevice>, DeviceError> {
        self.mock.discover()
    }

    fn open(&mut self, device: &DeviceId) -> Result<Box<dyn DeviceHandle>, DeviceError> {
        Ok(Box::new(RecordingHandle {
            inner: self.mock.open(device)?,
            sent: self.sent.clone(),
        }))
    }
}

impl DeviceHandle for RecordingHandle {
    fn id(&self) -> &DeviceId {
        self.inner.id()
    }

    fn read_input(
        &mut self,
        timeout: Duration,
    ) -> Result<Vec<(ControlId, ControlInput)>, DeviceError> {
        self.inner.read_input(timeout)
    }

    fn set_image(&mut self, control: ControlId, frame: &Frame) -> Result<(), DeviceError> {
        self.sent.lock().unwrap().push((control, frame.clone()));
        self.inner.set_image(control, frame)
    }

    fn clear_image(&mut self, control: ControlId) -> Result<(), DeviceError> {
        self.inner.clear_image(control)
    }

    fn set_brightness(&mut self, percent: u8) -> Result<(), DeviceError> {
        self.inner.set_brightness(percent)
    }

    fn flush(&mut self) -> Result<(), DeviceError> {
        self.inner.flush()
    }
}

/// The flashes `control` was shown in `sent` (each run of images with
/// `color` at the edge counts once), and whether every image was either
/// such a flash or `base`.
fn flashes_shown(
    sent: &[(ControlId, Frame)],
    control: ControlId,
    color: [u8; 3],
    base: &Frame,
) -> (usize, bool) {
    let mut flashes = 0;
    let mut on = false;
    let mut clean = true;
    for (_, frame) in sent.iter().filter(|(c, _)| *c == control) {
        let lit = edge(frame) == color;
        clean &= lit || frame == base;
        if lit && !on {
            flashes += 1;
        }
        on = lit;
    }
    (flashes, clean)
}

async fn connected(agent: &TestAgent, connected: bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let status = agent.status().await;
        let is = status
            .devices
            .iter()
            .any(|d| d.state == ConnectionState::Connected && d.page.is_some());
        if is == connected {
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

fn writes(mock: &MockBackend, device: &DeviceId, control: ControlId) -> usize {
    mock.control_writes(device)
        .get(&control)
        .copied()
        .unwrap_or(0)
}

/// The distinct images `control` showed during `period`.
fn watch(mock: &MockBackend, device: &DeviceId, control: ControlId, period: Duration) -> usize {
    let mut seen = BTreeSet::new();
    let until = Instant::now() + period;
    while Instant::now() < until {
        if let Some(frame) = mock.frames(device).get(&control) {
            seen.insert(frame.rgb().to_vec());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    seen.len()
}

/// Waits until `control` shows a pulsing border (several yellowish
/// images), however slow the runner.
fn pulses(mock: &MockBackend, device: &DeviceId, control: ControlId) {
    let mut seen = BTreeSet::new();
    let until = Instant::now() + TIMEOUT;
    while seen.len() < 3 {
        assert!(Instant::now() < until, "{} images", seen.len());
        if let Some(frame) = mock.frames(device).get(&control)
            && yellowish(edge(frame))
        {
            seen.insert(frame.rgb().to_vec());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn shows(mock: &MockBackend, device: &DeviceId, control: ControlId, frame: &Frame) -> bool {
    mock.wait_for(device, TIMEOUT, |frames, _| {
        frames.get(&control) == Some(frame)
    })
}

fn running(owner: &EffectOwner) -> EffectRequest {
    EffectRequest {
        owner: owner.clone(),
        target: EffectTarget::Trigger,
        spec: EffectSpec::pulse(RUNNING_YELLOW),
        layer: EffectLayer::Activity,
        lifetime: Lifetime::Scoped,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::too_many_lines, reason = "one scenario, step by step")]
async fn effects_animate_their_key_only_and_restore_it_exactly() {
    let dir = TempDir::new("deckpilot-key-effects");
    let profile = profile();
    let layout = &profile.layouts[0];
    let (layout_id, home) = (layout.id, layout.pages[0].id);
    let (paths, key_material) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MK2-FX");
    let sent = Sent::default();
    let recording = Recording {
        mock: mock.clone(),
        sent: sent.clone(),
    };
    let agent = TestAgent::start_with_backend(
        &paths,
        &key_material,
        &mock,
        Box::new(recording),
        None,
        None,
    );
    agent.unlock().await;
    connected(&agent, true).await;
    assert!(mock.wait_for(&device, TIMEOUT, |frames, _| frames.contains_key(&key(5))));
    std::thread::sleep(Duration::from_millis(200));
    let base = mock.frames(&device)[&key(1)].clone();

    // A run started by key 1 sets a pulse on its trigger key.
    let anchor = KeyAnchor {
        device: device.clone(),
        layout: layout_id,
        page: home,
        control: key(1),
    };
    let effects = agent.handle.key_effects().with_trigger(Some(anchor));
    let owner = EffectOwner::Execution(ExecutionId::new());
    effects.begin(&owner, Some(WorkflowId::new()));
    let others = (
        writes(&mock, &device, key(2)),
        writes(&mock, &device, key(5)),
    );
    effects.set(running(&owner)).unwrap();
    pulses(&mock, &device, key(1));

    // It animates at most 10 frames a second; the other keys are not
    // written at all.
    let before = writes(&mock, &device, key(1));
    let period = Duration::from_millis(1_500);
    assert!(watch(&mock, &device, key(1), period) >= 3);
    let animated = writes(&mock, &device, key(1)) - before;
    assert!(animated <= 15 + 2, "{animated} writes in {period:?}");
    assert_eq!(
        (
            writes(&mock, &device, key(2)),
            writes(&mock, &device, key(5))
        ),
        others,
        "unaffected keys are not redrawn"
    );

    // Another page: the effect is hidden, not moved, and nothing of it is
    // written there.
    mock.tap(&device, key(5));
    assert!(mock.wait_for(&device, TIMEOUT, |frames, _| frames.contains_key(&key(4))));
    std::thread::sleep(Duration::from_millis(200));
    let hidden = writes(&mock, &device, key(1));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(writes(&mock, &device, key(1)), hidden, "no stale frames");
    assert!(
        !mock.frames(&device).contains_key(&key(1)),
        "key 1 is blank"
    );
    // Back: the pulse again, on its own key.
    mock.tap(&device, key(0));
    pulses(&mock, &device, key(1));

    // Disconnected: nothing. Reconnected: still pulsing (it was not over).
    mock.unplug(&device);
    connected(&agent, false).await;
    let gone = mock.image_writes(&device);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        mock.image_writes(&device),
        gone,
        "nothing while disconnected"
    );
    mock.plug(&models::stream_deck_mk2(), "MK2-FX");
    connected(&agent, true).await;
    pulses(&mock, &device, key(1));

    // Cleared: the key's own image, byte for byte, and no more frames.
    assert_eq!(effects.clear(&owner, None, ClearScope::Owner), Ok(1));
    assert!(shows(&mock, &device, key(1), &base));
    std::thread::sleep(Duration::from_millis(200));
    let after = writes(&mock, &device, key(1));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(writes(&mock, &device, key(1)), after, "no timer left");
    assert!(effects.is_empty());

    // Five flashes, then the base again: counted from what the device
    // was sent, in order. A thread that is late draws every phase anyway.
    let before = sent.lock().unwrap().len();
    effects
        .set(EffectRequest {
            spec: EffectSpec::flash(SUCCESS_GREEN, 5),
            layer: EffectLayer::Completion,
            ..running(&owner)
        })
        .unwrap();
    assert!(mock.wait_for(&device, TIMEOUT, |frames, _| {
        frames
            .get(&key(1))
            .is_some_and(|f| edge(f) == SUCCESS_GREEN.0)
    }));
    let shown = || {
        let sent = sent.lock().unwrap();
        flashes_shown(&sent[before..], key(1), SUCCESS_GREEN.0, &base)
    };
    let until = Instant::now() + TIMEOUT;
    while !(shown().0 == 5 && mock.frames(&device).get(&key(1)) == Some(&base)) {
        assert!(Instant::now() < until, "{:?} flashes shown", shown());
        std::thread::sleep(Duration::from_millis(20));
    }
    // The effect is over: nothing more is drawn, nothing else was.
    let writes_of_key = || {
        sent.lock().unwrap()[before..]
            .iter()
            .filter(|(c, _)| *c == key(1))
            .count()
    };
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(shown(), (5, true));
    assert_eq!(mock.frames(&device)[&key(1)], base);
    // Exactly one write per phase: 5 on and 5 off (the last off is the
    // base again), and none while it stays over.
    let flash_writes = writes_of_key();
    assert_eq!(flash_writes, 10, "writes for 5 flashes");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(writes_of_key(), flash_writes, "no write after the flashes");

    // The owner ends: its pulse stops and the base is back.
    effects.set(running(&owner)).unwrap();
    pulses(&mock, &device, key(1));
    effects.end(&owner);
    assert!(shows(&mock, &device, key(1), &base));

    // Locked: hidden behind the lock notice, nothing animates.
    let other = EffectOwner::Execution(ExecutionId::new());
    effects.set(running(&other)).unwrap();
    pulses(&mock, &device, key(1));
    agent.request(Request::Lock).await.unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let locked = writes(&mock, &device, key(1));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        writes(&mock, &device, key(1)),
        locked,
        "nothing while locked"
    );
    agent.shutdown().await;

    // A restart: no effect survives; the key shows its own image.
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;
    connected(&agent, true).await;
    assert!(agent.handle.key_effects().is_empty());
    assert!(shows(&mock, &device, key(1), &base));
    std::thread::sleep(Duration::from_millis(300));
    let settled = writes(&mock, &device, key(1));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(writes(&mock, &device, key(1)), settled);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn several_keys_animate_at_once_and_runs_without_a_key_set_nothing() {
    let dir = TempDir::new("deckpilot-key-effects-many");
    let profile = profile();
    let layout = &profile.layouts[0];
    let (layout_id, home) = (layout.id, layout.pages[0].id);
    let (paths, key_material) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "MK2-FX2");
    let agent = TestAgent::start_unlocked(&paths, &key_material, &mock, None).await;
    connected(&agent, true).await;
    assert!(mock.wait_for(&device, TIMEOUT, |frames, _| frames.contains_key(&key(5))));

    // Without a trigger key: refused, nothing drawn.
    let unbound = agent.handle.key_effects();
    let owner = EffectOwner::Execution(ExecutionId::new());
    assert_eq!(
        unbound.set(running(&owner)).unwrap_err().code(),
        "no-trigger-key"
    );

    // Pulses on eight keys of the page, empty ones included.
    let effects = unbound.with_trigger(Some(KeyAnchor {
        device: device.clone(),
        layout: layout_id,
        page: home,
        control: key(1),
    }));
    for index in [1, 2, 3, 6, 7, 8, 9, 10] {
        effects
            .set(EffectRequest {
                target: EffectTarget::LayoutKey { index },
                ..running(&owner)
            })
            .unwrap();
    }
    for index in [1, 2, 3, 6, 7, 8, 9, 10] {
        pulses(&mock, &device, key(index));
    }
    // Bounded: eight keys at most 10 frames a second each.
    let before = mock.image_writes(&device);
    std::thread::sleep(Duration::from_secs(2));
    let rate = (mock.image_writes(&device) - before) / 2;
    assert!(rate <= 8 * 10 + 4, "{rate} writes a second");
    // Key 5, without an effect, is not written.
    let untouched = writes(&mock, &device, key(5));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(writes(&mock, &device, key(5)), untouched);

    effects.end(&owner);
    assert!(mock.wait_for(&device, TIMEOUT, |frames, _| {
        [1, 2, 3, 6, 7, 8, 9, 10]
            .iter()
            .all(|index| frames.get(&key(*index)).is_none_or(|f| !yellowish(edge(f))))
    }));
    assert!(effects.is_empty());
    agent.shutdown().await;
}
