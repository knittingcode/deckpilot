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
