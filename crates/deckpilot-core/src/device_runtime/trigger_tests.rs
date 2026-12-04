//! The trigger context of a key's input (`workflow.trigger.…`): captured
//! when the input is dispatched, from the device, control, page, layout and
//! profile of that moment; identical positions on two devices are two
//! keys, and a later page change never moves a captured one.

use std::sync::{Arc, Mutex};

use deckpilot_device::{ControlInput, models};

use super::*;
use crate::graph::NodeSpec;
use crate::{
    ActionHandler, ActionParameters, ActionType, ActionTypeId, ExecutionContext, LayoutPage, Os,
    RunOrigin, TriggerContext, TriggerGesture, TriggerType,
};

/// Records the trigger every run of it reads.
struct Probe {
    definition: ActionType,
    seen: Arc<Mutex<Vec<Option<TriggerContext>>>>,
}

impl ActionHandler for Probe {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(&self, _: &ActionParameters, context: &ExecutionContext<'_>) -> ActionResult {
        self.seen.lock().unwrap().push(context.trigger().cloned());
        ActionResult::success("ran")
    }
}

fn device(serial: &str) -> DeviceId {
    DeviceId {
        model: DeviceModelId::new(models::STREAM_DECK_MK2_ID),
        serial: serial.into(),
    }
}

fn key(index: u16) -> ControlId {
    ControlId::Key { index }
}

struct Setup {
    runtime: Runtime,
    seen: Arc<Mutex<Vec<Option<TriggerContext>>>>,
    probe: ActionInstanceId,
    profile: ProfileId,
    layout: LayoutId,
    home: PageId,
    second: PageId,
}

impl Setup {
    fn taken(&self) -> Vec<Option<TriggerContext>> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }

    fn input(&mut self, device: &DeviceId, index: u16, origin: RunOrigin) -> RuntimeOutcome {
        self.runtime
            .handle_event_as(
                &DeviceEvent::Input {
                    device: device.clone(),
                    control: key(index),
                    input: ControlInput::Press,
                },
                origin,
            )
            .unwrap()
    }
}

fn setup() -> Setup {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut registry = ActionRegistry::default();
    let id = ActionTypeId::new("test.trigger").unwrap();
    registry
        .register(Box::new(Probe {
            definition: ActionType {
                contexts: None,
                editor_navigation: None,
                title: None,
                id: id.clone(),
                name: "Trigger".into(),
                description: String::new(),
                category: "Test".into(),
                parameters: Vec::new(),
                requires_project: false,
                node: NodeSpec::default(),
                deprecated: false,
                controls: None,
            },
            seen: seen.clone(),
        }))
        .unwrap();
    let instance = registry
        .create_instance("Trigger", id, &ActionParameters::new())
        .unwrap();
    let probe_id = instance.id;
    let probe = BindingTarget::action(probe_id);
    let mut profile = Profile::new("Work");
    profile.actions.push(instance);
    let mut layout = DeviceLayout::new("Keys", DeviceModelId::new(models::STREAM_DECK_MK2_ID));
    let second = LayoutPage::new("Second");
    let home = layout.home_page;
    layout.pages[0].bindings = vec![
        ControlBinding::new(key(0), Trigger::Press, probe.clone()),
        ControlBinding::new(key(1), Trigger::LongPress, probe.clone()),
        ControlBinding::new(
            key(2),
            Trigger::Press,
            BindingTarget::OpenPage { page: second.id },
        ),
    ];
    let second_id = second.id;
    layout.pages.push(second);
    layout
        .page_mut(second_id)
        .unwrap()
        .bindings
        .push(ControlBinding::new(key(0), Trigger::Press, probe));
    let (profile_id, layout_id) = (profile.id, layout.id);
    profile.layouts.push(layout);
    let mut runtime = Runtime::new(
        Engine::new(registry),
        ModelCatalog::builtin(),
        MachineConfig::new(Os::current()),
    );
    runtime.set_profile(Some(profile), None);
    for serial in ["A1", "B2"] {
        runtime
            .handle_event(&DeviceEvent::Connected {
                device: device(serial),
            })
            .unwrap();
    }
    Setup {
        runtime,
        seen,
        probe: probe_id,
        profile: profile_id,
        layout: layout_id,
        home,
        second: second_id,
    }
}

#[test]
fn the_same_key_on_two_devices_is_two_triggers() {
    let mut s = setup();
    for serial in ["A1", "B2"] {
        s.input(&device(serial), 0, RunOrigin::Key);
    }
    let seen = s.taken();
    let [Some(a), Some(b)] = seen.as_slice() else {
        panic!("{seen:?}");
    };
    for (trigger, serial) in [(a, "A1"), (b, "B2")] {
        assert_eq!(trigger.kind, TriggerType::Key);
        let key = trigger.key.as_ref().unwrap();
        assert_eq!(key.device, device(serial));
        assert_eq!(
            (key.control, key.profile, key.layout, key.page, key.gesture),
            (
                self::key(0),
                s.profile,
                s.layout,
                s.home,
                Some(TriggerGesture::Press)
            )
        );
    }
    assert_ne!(
        a.key.as_ref().unwrap().key_id(),
        b.key.as_ref().unwrap().key_id()
    );
}

#[test]
fn a_long_press_and_a_simulated_press_say_so() {
    let mut s = setup();
    s.runtime
        .dispatch_gesture(&device("B2"), key(1), crate::gesture::Gesture::LongPress)
        .unwrap();
    s.input(&device("A1"), 0, RunOrigin::Simulated);
    let seen = s.taken();
    let [Some(long), Some(simulated)] = seen.as_slice() else {
        panic!("{seen:?}");
    };
    assert_eq!(long.kind, TriggerType::Gesture);
    let key = long.key.as_ref().unwrap();
    assert_eq!(
        (&key.device, key.control, key.gesture),
        (&device("B2"), self::key(1), Some(TriggerGesture::LongPress))
    );
    assert_eq!(simulated.kind, TriggerType::Simulated);
    assert_eq!(simulated.device(), Some(&device("A1")));
}

#[test]
fn a_captured_trigger_stays_where_the_key_was() {
    let mut s = setup();
    let captured = s
        .runtime
        .capture_trigger(&device("B2"), key(0), None, RunOrigin::Key);
    // B2 moves to its second page; A1 stays home.
    s.input(&device("B2"), 2, RunOrigin::Key);
    assert_eq!(s.runtime.current_page(&device("B2")), Some(s.second));
    assert_eq!(captured.key.as_ref().unwrap().page, s.home);
    s.input(&device("B2"), 0, RunOrigin::Key);
    s.input(&device("A1"), 0, RunOrigin::Key);
    let seen = s.taken();
    let pages: Vec<_> = seen
        .iter()
        .map(|t| t.as_ref().unwrap().key.as_ref().unwrap().page)
        .collect();
    assert_eq!(pages, [s.second, s.home]);
    // Without a profile there is no key to capture.
    s.runtime.set_profile(None, None);
    let none = s
        .runtime
        .capture_trigger(&device("A1"), key(0), None, RunOrigin::Gesture);
    assert_eq!(none, TriggerContext::without_key(TriggerType::Gesture));
}

/// A Random Action's pick, a Multi Action Switch's state (both run through
/// `run_picked`) and a plugin's detached action keep the capture of the
/// press that started them.
#[test]
fn picks_and_detached_actions_keep_the_press_capture() {
    let mut s = setup();
    let captured = s.runtime.capture_trigger(
        &device("B2"),
        key(6),
        Some(TriggerGesture::DoubleClick),
        RunOrigin::Gesture,
    );
    s.runtime
        .run_picked(
            &device("B2"),
            BindingTarget::action(s.probe),
            RunOrigin::Gesture,
            Some(&captured),
        )
        .unwrap();
    let run = s
        .runtime
        .detached_action(
            s.probe,
            None,
            Some(device("B2")),
            RunOrigin::Gesture,
            Some(ActionContext::Key),
            Some(captured.clone()),
        )
        .unwrap();
    assert!(run.run().unwrap().is_success());
    assert_eq!(s.taken(), [Some(captured.clone()), Some(captured)]);
}
