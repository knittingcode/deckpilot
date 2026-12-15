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
    ///
    /// Not a plain getter: it first lets go of the effects that ended by
    /// themselves (the registry otherwise drops them at its next change),
    /// under the registry's lock, and when that changes a device it asks
    /// the service to redraw that device. Keep it off hot paths.
    pub fn len(&self) -> usize {
        let (count, changed) = {
            let mut state = self.effects.lock();
            let now = state.now();
            let changed = state.registry.prune(now);
            (state.registry.len(), changed)
        };
        self.redraw(changed);
        count
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn redraw(&self, changed: Changed) {
        if !changed.is_empty() {
            let _ = self.commands.send(Command::KeyEffectsChanged(changed));
        }
    }

    /// Effects of `changed` only ended by themselves (a refused set or
    /// clear let go of them): watchers are told, nothing is drawn.
    fn ended(&self, changed: Changed) {
        if !changed.is_empty() {
            let _ = self.commands.send(Command::KeyEffectsEnded(changed));
        }
    }
}

impl KeyEffects for KeyEffectsHandle {
    fn begin(&self, owner: &EffectOwner, workflow: Option<WorkflowId>) {
        self.effects.lock().registry.begin(owner, workflow);
    }

    fn set(&self, request: EffectRequest) -> Result<EffectInstanceId, EffectRefusal> {
        let (result, mut changed) = {
            let mut state = self.effects.lock();
            let now = state.now();
            // What ended by itself is let go of first, so a refused set
            // does not swallow that change (#703).
            let ended = state.registry.prune(now);
            (
                state.registry.set(request, self.trigger.as_ref(), now),
                ended,
            )
        };
        match result {
            Ok((id, set)) => {
                changed.extend(set);
                self.redraw(changed);
                Ok(id)
            }
            Err(refusal) => {
                self.ended(changed);
                Err(refusal)
            }
        }
    }

    fn clear(
        &self,
        owner: &EffectOwner,
        target: Option<EffectTarget>,
        scope: ClearScope,
    ) -> Result<u32, EffectRefusal> {
        let (result, mut changed) = {
            let mut state = self.effects.lock();
            let now = state.now();
            // As in `set`: a refused clear still reports what ended.
            let ended = state.registry.prune(now);
            let result =
                state
                    .registry
                    .clear(owner, target.as_ref(), self.trigger.as_ref(), scope, now);
            (result, ended)
        };
        match result {
            Ok((count, cleared)) => {
                changed.extend(cleared);
                self.redraw(changed);
                Ok(count)
            }
            Err(refusal) => {
                self.ended(changed);
                Err(refusal)
            }
        }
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

/// How long the feedback thread waits for a session's end before it looks
/// again whether the agent still has its sessions (it stops with them).
const FOLLOW_INTERVAL: Duration = Duration::from_secs(2);

/// Shows terminal session `session`'s state on the key that started it
/// (`terminal.run`'s `keyFeedback`, `docs/key-effects.md`): the profile's
/// running effect now, then, on its own thread, the effect of how it ended
/// (success, failure, a signal or a lost session as a failure, stopped as
/// cancelled). The effects are the session's (`EffectOwner::Session`):
/// they rank from its start, its result replaces only its own running
/// effect, and it never clears another owner's. Never blocks the caller
/// beyond one short lock; logs ids and the status only.
pub(crate) fn follow_session(
    effects: &KeyEffectsHandle,
    terminals: std::sync::Weak<crate::terminal::Terminals>,
    session: u64,
    feedback: &deckpilot_core::terminal::TerminalFeedback,
) {
    use deckpilot_core::key_effects::{EffectLayer, EffectState, Lifetime};
    let owner = EffectOwner::Session(session);
    let request = |state: EffectState| {
        feedback.profile.spec(state).map(|spec| EffectRequest {
            owner: owner.clone(),
            target: EffectTarget::Key(feedback.key.key_ref()),
            spec: *spec,
            layer: match state {
                EffectState::Running => EffectLayer::Activity,
                _ => EffectLayer::Completion,
            },
            lifetime: Lifetime::Scoped,
        })
    };
    effects.begin(&owner, None);
    if let Some(running) = request(EffectState::Running)
        && let Err(refusal) = effects.set(running)
    {
        tracing::info!(
            session,
            code = refusal.code(),
            "the key does not show the session running"
        );
    }
    let ended: Vec<_> = [
        EffectState::Succeeded,
        EffectState::Failed,
        EffectState::Cancelled,
    ]
    .into_iter()
    .map(|state| (state, request(state)))
    .collect();
    let follower = effects.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("terminal-{session}-feedback"))
        .spawn(move || {
            let status = session_status(&terminals, session);
            let state = EffectState::of_terminal(status);
            if let Some((_, Some(request))) = ended.into_iter().find(|(s, _)| *s == state)
                && let Err(refusal) = follower.set(request)
            {
                tracing::info!(
                    session,
                    code = refusal.code(),
                    "the key does not show how the session ended"
                );
            }
            tracing::debug!(
                session,
                status = status.as_str(),
                "key feedback of a terminal session"
            );
            follower.end(&EffectOwner::Session(session));
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, session, "the key cannot follow the terminal session");
        effects.end(&owner);
    }
}

/// How session `session` ended, waiting for it: `lost` when it is gone
/// without an end DeckPilot saw (or the agent stopped).
fn session_status(
    terminals: &std::sync::Weak<crate::terminal::Terminals>,
    session: u64,
) -> deckpilot_core::terminal::TerminalStatus {
    use deckpilot_core::terminal::{SessionExit, TerminalStatus, classify, exit_zero};
    loop {
        let Some(sessions) = terminals.upgrade() else {
            return TerminalStatus::Lost;
        };
        match sessions.wait_exit(session, FOLLOW_INTERVAL) {
            Ok(Some(exit)) => {
                return classify(
                    &SessionExit {
                        code: exit.code,
                        signal: exit.signal,
                        terminated: exit.terminated,
                        ended_at: exit.ended_at,
                    },
                    &exit_zero,
                );
            }
            Ok(None) => {}
            Err(_) => return TerminalStatus::Lost,
        }
    }
}

/// The user's key appearance profiles as stored
/// (`SqliteStore::effect_profile`), for actions that name one
/// (`keyFeedback`, Set Key Effect) through the engine
/// ([`EffectProfiles`](deckpilot_core::key_effects::EffectProfiles)). The
/// store's connection stays on the service task, so actions, which run on
/// threads of their own, read this copy; the service loads it with the
/// configuration and again after every save or delete, so an edit applies
/// to the next run.
#[derive(Clone, Default)]
pub(crate) struct StoredProfiles(
    Arc<
        std::sync::RwLock<
            std::collections::BTreeMap<
                deckpilot_core::key_effects::EffectProfileId,
                deckpilot_core::key_effects::EffectProfile,
            >,
        >,
    >,
);

impl std::fmt::Debug for StoredProfiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredProfiles").finish_non_exhaustive()
    }
}

impl StoredProfiles {
    /// Reads the user's profiles from `store`; on failure keeps none (an
    /// action naming one then shows nothing or fails clearly).
    pub(crate) fn load(&self, store: &deckpilot_storage::SqliteStore) {
        let profiles = match store.effect_profiles() {
            Ok(all) => all
                .into_iter()
                .filter(|entry| !entry.builtin)
                .map(|entry| (entry.profile.id.clone(), entry.profile))
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "cannot read the key appearance profiles");
                std::collections::BTreeMap::new()
            }
        };
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = profiles;
    }
}

impl deckpilot_core::key_effects::EffectProfiles for StoredProfiles {
    fn profile(
        &self,
        id: &deckpilot_core::key_effects::EffectProfileId,
    ) -> Option<deckpilot_core::key_effects::EffectProfile> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use deckpilot_core::key_effects::{
        ClearScope, EffectLayer, EffectOwner, EffectRefusal, EffectRequest, EffectSpec,
        EffectTarget, KeyAnchor, KeyEffects, Lifetime, SUCCESS_GREEN,
    };
    use deckpilot_core::{ExecutionId, LayoutId, PageId};
    use deckpilot_device::{ControlId, DeviceId, DeviceModelId};

    use super::{Duration, KeyEffectsHandle, SharedEffects};
    use crate::service::Command;

    /// A refused set or clear still reports an effect that ended by itself
    /// meanwhile (#703): it lets go of it, and watchers must hear of it, or
    /// they keep the ended effect until the next change. The device is not
    /// drawn again for it (its animator already did).
    #[test]
    fn a_refused_set_or_clear_still_reports_what_ended() {
        let now = Arc::new(AtomicU64::new(1_000));
        let clock = {
            let now = now.clone();
            Arc::new(move || Duration::from_millis(now.load(Ordering::SeqCst)))
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let device = DeviceId {
            model: DeviceModelId::new("elgato-stream-deck-mk2"),
            serial: "A".into(),
        };
        let anchor = KeyAnchor {
            device: device.clone(),
            layout: LayoutId::new(),
            page: PageId::new(),
            control: ControlId::Key { index: 0 },
        };
        let effects =
            KeyEffectsHandle::new(SharedEffects::new(clock), tx).with_trigger(Some(anchor));
        let owner = EffectOwner::Execution(ExecutionId::new());
        let flash = || EffectRequest {
            owner: owner.clone(),
            target: EffectTarget::Trigger,
            spec: EffectSpec::flash(SUCCESS_GREEN, 5),
            layer: EffectLayer::Completion,
            lifetime: Lifetime::Scoped,
        };
        // (drawn again, only reported to watchers)
        let mut reported = || {
            let (mut drawn, mut ended) = (Vec::new(), Vec::new());
            while let Ok(command) = rx.try_recv() {
                match command {
                    Command::KeyEffectsChanged(changed) => drawn.extend(changed),
                    Command::KeyEffectsEnded(changed) => ended.extend(changed),
                    _ => {}
                }
            }
            (drawn, ended)
        };
        let one = vec![device.clone()];

        // An ended owner may still flash its result, but not pulse.
        effects.begin(&owner, None);
        effects.end(&owner);

        // Refused set: the flash that ended is reported, not drawn.
        effects.set(flash()).unwrap();
        assert_eq!(reported(), (one.clone(), vec![]));
        now.fetch_add(1_200, Ordering::SeqCst);
        let refused = effects.set(EffectRequest {
            layer: EffectLayer::Activity,
            spec: EffectSpec::pulse(SUCCESS_GREEN),
            ..flash()
        });
        assert_eq!(refused, Err(EffectRefusal::OwnerEnded));
        assert_eq!(reported(), (vec![], one.clone()), "the refused set");

        // Refused clear: a session may not clear a whole workflow.
        effects.set(flash()).unwrap();
        assert_eq!(reported(), (one.clone(), vec![]));
        now.fetch_add(1_200, Ordering::SeqCst);
        let session = EffectOwner::Session(7);
        assert_eq!(
            effects.clear(&session, None, ClearScope::Workflow),
            Err(EffectRefusal::TargetNotPermitted)
        );
        assert_eq!(reported(), (vec![], one), "the refused clear");
    }
}
