//! The agent's key effects (`docs/key-effects.md`): the registry of every
//! effect, and the handle actions and the plugin host start and stop them
//! through ([`KeyEffectsHandle`], a [`KeyEffects`]).
//!
//! The registry is pure ([`EffectRegistry`]); here it is shared behind one
//! short mutex and timed by the animators' clock, so an effect's start is
//! on the same clock its frames are. A change tells the service which
//! devices to redraw ([`crate::service`]'s `KeyEffectsChanged`); the
//! service hands the shown page's effects to the device's animator
//! (`animation.rs`). Nothing here touches a device, and nothing is stored:
//! an agent restart starts with no effects, and the keys show their own
//! look.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use deckpilot_core::WorkflowId;
use deckpilot_core::key_effects::{
    Changed, ClearScope, EffectInstanceId, EffectOwner, EffectRefusal, EffectRegistry,
    EffectRequest, EffectTarget, KeyAnchor, KeyEffects,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::marquee::MarqueeClock;
use crate::service::Command;

/// The registry and the clock it is timed by.
pub(crate) struct EffectState {
    pub(crate) registry: EffectRegistry,
    pub(crate) clock: MarqueeClock,
}

impl EffectState {
    pub(crate) fn now(&self) -> Duration {
        (self.clock)()
    }
}

/// Shared between the service and every [`KeyEffectsHandle`].
#[derive(Clone)]
pub(crate) struct SharedEffects(Arc<Mutex<EffectState>>);

impl std::fmt::Debug for SharedEffects {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedEffects").finish_non_exhaustive()
    }
}

impl SharedEffects {
    pub(crate) fn new(clock: MarqueeClock) -> Self {
        Self(Arc::new(Mutex::new(EffectState {
            registry: EffectRegistry::default(),
            clock,
        })))
    }

    /// The state; a panic elsewhere while it was held leaves it usable
    /// (every change is complete before the lock is released).
    pub(crate) fn lock(&self) -> MutexGuard<'_, EffectState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_clock(&self, clock: MarqueeClock) {
        self.lock().clock = clock;
    }
}

/// Starts and stops key effects for one caller: an action of a run (bound
/// to the key that started it, [`KeyEffectsHandle::with_trigger`]), the
/// automatic feedback of a terminal session, or the plugin host. Calls
/// take one short lock and never wait for a device.
#[derive(Clone)]
pub struct KeyEffectsHandle {
    effects: SharedEffects,
    commands: UnboundedSender<Command>,
    trigger: Option<KeyAnchor>,
}

impl std::fmt::Debug for KeyEffectsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyEffectsHandle")
            .field("trigger", &self.trigger.is_some())
            .finish_non_exhaustive()
    }
}

impl KeyEffectsHandle {
    pub(crate) fn new(effects: SharedEffects, commands: UnboundedSender<Command>) -> Self {
        Self {
            effects,
            commands,
            trigger: None,
        }
    }

    /// The same handle for a run started by `trigger` (or by no key):
    /// [`EffectTarget::Trigger`] and [`EffectTarget::LayoutKey`] resolve
    /// against it.
    #[must_use]
    pub fn with_trigger(&self, trigger: Option<KeyAnchor>) -> Self {
        Self {
            trigger,
            ..self.clone()
        }
    }

    /// Every effect of `plugin` stops (it stopped, crashed, was disabled
    /// or uninstalled).
    pub fn end_plugin(&self, plugin: &str) {
        let changed = {
            let mut state = self.effects.lock();
            let now = state.now();
            state.registry.end_plugin(plugin, now)
        };
        self.redraw(changed);
    }

    /// How many effects there are, hidden ones included (diagnostics).
    pub fn len(&self) -> usize {
        self.effects.lock().registry.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn redraw(&self, changed: Changed) {
        if !changed.is_empty() {
            let _ = self.commands.send(Command::KeyEffectsChanged(changed));
        }
    }
}

impl KeyEffects for KeyEffectsHandle {
    fn begin(&self, owner: &EffectOwner, workflow: Option<WorkflowId>) {
        self.effects.lock().registry.begin(owner, workflow);
    }

    fn set(&self, request: EffectRequest) -> Result<EffectInstanceId, EffectRefusal> {
        let (id, changed) = {
            let mut state = self.effects.lock();
            let now = state.now();
            state.registry.set(request, self.trigger.as_ref(), now)?
        };
        self.redraw(changed);
        Ok(id)
    }

    fn clear(
        &self,
        owner: &EffectOwner,
        target: Option<EffectTarget>,
        scope: ClearScope,
    ) -> Result<u32, EffectRefusal> {
        let (count, changed) = {
            let mut state = self.effects.lock();
            let now = state.now();
            state
                .registry
                .clear(owner, target.as_ref(), self.trigger.as_ref(), scope, now)?
        };
        self.redraw(changed);
        Ok(count)
    }

    fn end(&self, owner: &EffectOwner) {
        let changed = {
            let mut state = self.effects.lock();
            let now = state.now();
            state.registry.end(owner, now)
        };
        self.redraw(changed);
    }
}
