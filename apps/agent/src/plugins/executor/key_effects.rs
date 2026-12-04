//! Plugin API 1.15's `keyEffect.set` and `keyEffect.clear`
//! (`docs/key-effects.md`, "Plugins").
//!
//! The broker decided that the plugin holds `keyEffects` with a scope that
//! reaches the kind of target. Here the target is resolved against the
//! invocation's own trigger key (from the engine, never from the plugin)
//! and checked once more against the scope: under `trigger` only that key,
//! under `layout` the keys of its device and layout, under `devices` any
//! key a valid key id names. The effect is read into DeckPilot's own
//! [`EffectSpec`] and every bound checked ([`EffectSpec::validate`]); a
//! pulse or a steady border without its own end gets
//! [`MAX_PLUGIN_EFFECT_MS`], so nothing a plugin starts runs forever. The
//! agent's registry then applies the plugin's limits (8 effects, a full
//! key refuses rather than evicts) and its rate (5 a second, bursts of
//! 10), shared with DeckPilot's own Set Key Effect.
//!
//! Ownership ([`PluginKeyEffects`]): the owner is the plugin in its
//! workflow run (`Plugin { plugin, execution }`); outside a run, each
//! invocation has an owner id of its own ([`EffectContext::for_invocation`]),
//! so queued presses never share one. The lane begins the owner when it
//! starts the invocation ([`Executor::start_key_effects`]); dropping the
//! executor ends it, however the invocation ended ([`InvocationEffects`]).
//! A run's effects end when that run ends, and every effect of the plugin,
//! persistent ones too, when its host fails during an invocation (a crash,
//! a trap, a timeout; [`Executor::key_effects_host_failed`]) or it stops:
//! a disable, an update or an uninstall ([`PluginKeyEffects::plugin_stopped`]).
//! An ended plugin owner sets no effect at all. A plugin clears only its
//! own effects.
//!
//! The plugin never reaches a device or sends pixels: DeckPilot draws the
//! effect, on the device's animation thread, within its budget. Logs carry
//! the plugin, the operation and the outcome code, never the effect.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use deckpilot_core::key_effects::{
    ClearScope, EffectError, EffectInstanceId, EffectLayer, EffectOwner, EffectRefusal,
    EffectRequest, EffectSpec, EffectTarget, KeyAnchor, KeyEffects as _, KeyRef, Lifetime,
};
use deckpilot_core::{ExecutionId, TriggerKey, WorkflowId};
use deckpilot_ipc::AgentEvent;
use deckpilot_plugin_abi::key_effects::{
    self as abi, KeyEffectClear, KeyEffectClearReply, KeyEffectSet, KeyEffectSetReply,
    KeyEffectsScope, MAX_PLUGIN_EFFECT_MS, codes,
};
use deckpilot_plugin_abi::{CallErrorCode, CallResult};
use deckpilot_plugin_broker::PluginId;
use tokio::sync::broadcast;
use tracing::{debug, warn};

use super::Executor;
use crate::effects::KeyEffectsHandle;

/// Runs whose plugin owners are remembered at most; past it the oldest
/// run's plugin effects end (a run that long-lived is the exception).
pub(crate) const MAX_TRACKED_RUNS: usize = 256;

/// What the engine knows of an invocation for its key effects, never
/// anything the plugin said: the key that started its run (captured at the
/// press), the run and its workflow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EffectContext {
    pub trigger: Option<KeyAnchor>,
    pub execution: Option<ExecutionId>,
    pub workflow: Option<WorkflowId>,
    /// An invocation outside a workflow run (a key's direct action, the
    /// app): its own owner id, made when the invocation is attached, so
    /// two quick presses never share an owner. `None` within a run, whose
    /// nodes share the run's owner.
    pub invocation: Option<ExecutionId>,
}

impl EffectContext {
    /// The key a run's trigger names, as an effect's anchor.
    pub fn anchor_of(key: &TriggerKey) -> KeyAnchor {
        KeyAnchor {
            device: key.device.clone(),
            layout: key.layout,
            page: key.page,
            control: key.control,
        }
    }

    /// The same context, owned by this invocation alone when it is not a
    /// node of a workflow run.
    #[must_use]
    pub fn for_invocation(mut self) -> Self {
        if self.execution.is_none() {
            self.invocation = Some(ExecutionId::new());
        }
        self
    }

    /// The owner of the invocation's effects: the plugin in its run, or in
    /// this invocation alone.
    fn owner(&self, plugin: &str) -> EffectOwner {
        EffectOwner::Plugin {
            plugin: plugin.to_owned(),
            execution: self.execution.or(self.invocation),
        }
    }
}

/// The agent's key effects as the plugin runtime reaches them, and which
/// plugins took part in which runs, so that their effects end with the
/// run.
pub(crate) struct PluginKeyEffects {
    handle: KeyEffectsHandle,
    /// Oldest first.
    runs: Mutex<Vec<(ExecutionId, BTreeSet<String>)>>,
}

impl std::fmt::Debug for PluginKeyEffects {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginKeyEffects").finish_non_exhaustive()
    }
}

impl PluginKeyEffects {
    pub fn new(handle: KeyEffectsHandle) -> Arc<Self> {
        Arc::new(Self {
            handle,
            runs: Mutex::new(Vec::new()),
        })
    }

    /// [`PluginKeyEffects::new`], ending a run's plugin effects when the
    /// agent reports the run finished (succeeded, failed or cancelled).
    /// The watcher ends with the agent's event channel.
    pub fn start(handle: KeyEffectsHandle, events: &broadcast::Sender<AgentEvent>) -> Arc<Self> {
        let effects = Self::new(handle);
        let mut finished = events.subscribe();
        let weak = Arc::downgrade(&effects);
        let spawned = std::thread::Builder::new()
            .name("plugin-key-effects".into())
            .spawn(move || {
                loop {
                    match finished.blocking_recv() {
                        Ok(AgentEvent::ExecutionFinished { execution }) => {
                            let Some(effects) = weak.upgrade() else {
                                return;
                            };
                            effects.run_ended(execution.id);
                        }
                        Ok(_) => {}
                        // Missed events: those runs' plugin effects still
                        // end at their own bound (MAX_PLUGIN_EFFECT_MS) or
                        // when the plugin stops.
                        Err(broadcast::error::RecvError::Lagged(missed)) => {
                            warn!(missed, "plugin key effects missed run ends");
                        }
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                }
            });
        if let Err(error) = spawned {
            warn!(%error, "cannot watch runs for plugin key effects");
        }
        effects
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, Vec<(ExecutionId, BTreeSet<String>)>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An invocation of `plugin` starts: its owner ranks from now (an
    /// owner already known keeps its place), and a run's owner is
    /// remembered until the run ends.
    pub fn begin(&self, plugin: &str, context: &EffectContext) {
        self.handle.begin(&context.owner(plugin), context.workflow);
        let Some(execution) = context.execution else {
            return;
        };
        let evicted = {
            let mut runs = self.runs();
            if let Some((_, plugins)) = runs.iter_mut().find(|(id, _)| *id == execution) {
                plugins.insert(plugin.to_owned());
                None
            } else {
                runs.push((execution, BTreeSet::from([plugin.to_owned()])));
                (runs.len() > MAX_TRACKED_RUNS).then(|| runs.remove(0))
            }
        };
        if let Some((execution, plugins)) = evicted {
            self.end_run(execution, &plugins);
        }
    }

    /// An invocation of `plugin` ended, however (a result, a failure, a
    /// crash, a refusal). Without a run it was the owner's whole life; a
    /// run's owner lives on until the run ends.
    pub fn invocation_ended(&self, plugin: &str, context: &EffectContext) {
        if context.execution.is_none() {
            self.handle.end(&context.owner(plugin));
        }
    }

    /// `plugin`'s host crashed during an invocation (a trap, a timeout, a
    /// protocol failure, a panic): every effect it set ends, as when it
    /// stops.
    pub fn plugin_crashed(&self, plugin: &str) {
        warn!(plugin, "a plugin's host failed; its key effects end");
        self.plugin_stopped(plugin);
    }

    /// The run `execution` ended: the scoped effects its plugins set stop
    /// (completion flashes run out, persistent ones keep their timeout).
    pub fn run_ended(&self, execution: ExecutionId) {
        let ended = {
            let mut runs = self.runs();
            runs.iter()
                .position(|(id, _)| *id == execution)
                .map(|at| runs.remove(at))
        };
        if let Some((execution, plugins)) = ended {
            self.end_run(execution, &plugins);
        }
    }

    fn end_run(&self, execution: ExecutionId, plugins: &BTreeSet<String>) {
        for plugin in plugins {
            self.handle.end(&EffectOwner::Plugin {
                plugin: plugin.clone(),
                execution: Some(execution),
            });
        }
    }

    /// `plugin` stopped (a crash, a disable, an update, an uninstall,
    /// quarantine): every effect it set ends, persistent ones too.
    pub fn plugin_stopped(&self, plugin: &str) {
        self.handle.end_plugin(plugin);
        for (_, plugins) in self.runs().iter_mut() {
            plugins.remove(plugin);
        }
    }

    #[cfg(test)]
    pub fn handle(&self) -> &KeyEffectsHandle {
        &self.handle
    }
}

/// Why a request was refused, as the guest sees it: the registry's stable
/// code first (`effect-limit: …`), and an error code a plugin can act on.
fn refused(refusal: &EffectRefusal) -> CallResult {
    let code = match refusal {
        EffectRefusal::Invalid(_) | EffectRefusal::InvalidTarget => CallErrorCode::BadRequest,
        EffectRefusal::Rate => CallErrorCode::Throttled,
        EffectRefusal::TargetNotPermitted => CallErrorCode::NotPermitted,
        EffectRefusal::Limit | EffectRefusal::NoTriggerKey | EffectRefusal::OwnerEnded => {
            CallErrorCode::Failed
        }
    };
    CallResult::error(code, format!("{}: {refusal}", refusal.code()))
}

/// The key `text` names: a run's `workflow.trigger.key.id` (what plugins
/// are handed), else the registry's own key reference. The two forms differ
/// only for a device serial with `/` or `%`, which the workflow form
/// escapes: a text that reads as a workflow id is read as one, so a text
/// is never two keys. Either way the key it names is the one checked
/// against the scope and the one the effect goes on.
fn parse_key(text: &str) -> Option<KeyAnchor> {
    if let Some((device, layout, page, control)) = TriggerKey::parse_key_id(text) {
        return Some(KeyAnchor {
            device,
            layout,
            page,
            control,
        });
    }
    text.parse::<KeyRef>().ok().map(|key| key.anchor().clone())
}

/// The key `target` means for an invocation whose run `trigger` started,
/// if `scope` reaches it.
pub(crate) fn resolve(
    target: &abi::EffectTarget,
    trigger: Option<&KeyAnchor>,
    scope: KeyEffectsScope,
) -> Result<KeyAnchor, EffectRefusal> {
    if !scope.covers(target.needs()) {
        return Err(EffectRefusal::TargetNotPermitted);
    }
    match target {
        abi::EffectTarget::Trigger => trigger.cloned().ok_or(EffectRefusal::NoTriggerKey),
        abi::EffectTarget::LayoutKey(index) => {
            let trigger = trigger.ok_or(EffectRefusal::NoTriggerKey)?;
            Ok(KeyAnchor {
                control: deckpilot_device::ControlId::Key { index: *index },
                ..trigger.clone()
            })
        }
        abi::EffectTarget::Key(text) => {
            let anchor = parse_key(text).ok_or(EffectRefusal::InvalidTarget)?;
            let permitted = match scope {
                KeyEffectsScope::Devices => true,
                KeyEffectsScope::Layout => trigger.is_some_and(|trigger| {
                    trigger.device == anchor.device && trigger.layout == anchor.layout
                }),
                KeyEffectsScope::Trigger => trigger == Some(&anchor),
            };
            if permitted {
                Ok(anchor)
            } else {
                Err(EffectRefusal::TargetNotPermitted)
            }
        }
    }
}

/// The effect as DeckPilot's own definition, checked, with an end when it
/// has none of its own.
pub(crate) fn spec_of(effect: &abi::Effect) -> Result<EffectSpec, EffectRefusal> {
    // The ABI's effect is DeckPilot's own JSON; one that does not read as
    // DeckPilot's is refused like a value out of range.
    let mut spec: EffectSpec = serde_json::to_value(effect)
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
        .ok_or(EffectRefusal::Invalid(EffectError::OutOfRange {
            parameter: "effect",
            bounds: "a pulse, a flash or a solid border",
        }))?;
    match &mut spec {
        EffectSpec::Pulse { timeout_ms, .. } => {
            timeout_ms.get_or_insert(MAX_PLUGIN_EFFECT_MS);
        }
        EffectSpec::Solid { duration_ms, .. } => {
            duration_ms.get_or_insert(MAX_PLUGIN_EFFECT_MS);
        }
        EffectSpec::Flash { .. } => {}
    }
    spec.validate()?;
    Ok(spec)
}

fn layer_of(layer: abi::EffectLayer) -> EffectLayer {
    match layer {
        abi::EffectLayer::Status => EffectLayer::Status,
        abi::EffectLayer::Activity => EffectLayer::Activity,
        abi::EffectLayer::Completion => EffectLayer::Completion,
    }
}

impl Executor {
    /// The invocation's key effects: the agent's, and what the engine knows
    /// of its run.
    /// The invocation of `plugin` reaches the agent's key effects with
    /// what the engine knows of its run. Nothing is registered yet: the
    /// owner begins when the lane starts the invocation
    /// ([`Executor::start_key_effects`]) and ends when the executor is
    /// dropped, however the invocation ended.
    pub(crate) fn with_key_effects(
        mut self,
        effects: Option<Arc<PluginKeyEffects>>,
        plugin: &str,
        context: EffectContext,
    ) -> Self {
        self.key_effects = effects.map(|effects| InvocationEffects {
            effects,
            plugin: plugin.to_owned(),
            context: context.for_invocation(),
            started: false,
        });
        self
    }

    /// The lane starts the invocation: its owner ranks from now, and a
    /// run's owner is remembered until the run ends.
    pub(crate) fn start_key_effects(&mut self) {
        if let Some(invocation) = &mut self.key_effects {
            invocation
                .effects
                .begin(&invocation.plugin, &invocation.context);
            invocation.started = true;
        }
    }

    /// The invocation's host failed: every effect of the plugin ends.
    pub(crate) fn key_effects_host_failed(&self) {
        if let Some(invocation) = &self.key_effects {
            invocation.effects.plugin_crashed(&invocation.plugin);
        }
    }

    fn effects(&self) -> Result<(&Arc<PluginKeyEffects>, &EffectContext), CallResult> {
        self.key_effects
            .as_ref()
            .map(|invocation| (&invocation.effects, &invocation.context))
            .ok_or_else(|| {
                CallResult::error(
                    CallErrorCode::Unavailable,
                    format!(
                        "{}: this DeckPilot draws no key effects here",
                        codes::UNAVAILABLE
                    ),
                )
            })
    }

    /// `keyEffect.set`, which the broker allowed under `scope`.
    pub(super) fn set_key_effect(
        &self,
        plugin: &PluginId,
        request: &KeyEffectSet,
        scope: KeyEffectsScope,
    ) -> CallResult {
        let (effects, context) = match self.effects() {
            Ok(effects) => effects,
            Err(unavailable) => return unavailable,
        };
        let result = (|| {
            let anchor = resolve(&request.target, context.trigger.as_ref(), scope)?;
            let spec = spec_of(&request.effect)?;
            let layer = layer_of(
                request
                    .layer
                    .unwrap_or_else(|| request.effect.default_layer()),
            );
            // The ABI's bounds again (never clamped): 1 s to 1 h.
            let lifetime = match request.persistent_timeout_ms {
                None => Lifetime::Scoped,
                Some(timeout_ms)
                    if (abi::MIN_PERSISTENT_TIMEOUT_MS..=MAX_PLUGIN_EFFECT_MS)
                        .contains(&timeout_ms) =>
                {
                    Lifetime::Persistent { timeout_ms }
                }
                Some(_) => {
                    return Err(EffectRefusal::Invalid(EffectError::OutOfRange {
                        parameter: "persistentTimeoutMs",
                        bounds: "1000–3600000",
                    }));
                }
            };
            effects.handle.set(EffectRequest {
                owner: context.owner(plugin.as_str()),
                target: EffectTarget::Key(anchor.key_ref()),
                spec,
                layer,
                lifetime,
            })
        })();
        log(plugin, "keyEffect.set", result.as_ref().err());
        match result {
            Ok(instance) => reply(&KeyEffectSetReply {
                instance: instance.to_string(),
            }),
            Err(refusal) => refused(&refusal),
        }
    }

    /// `keyEffect.clear`, which the broker allowed under `scope`: the
    /// plugin's own effects only.
    pub(super) fn clear_key_effects(
        &self,
        plugin: &PluginId,
        request: &KeyEffectClear,
        scope: KeyEffectsScope,
    ) -> CallResult {
        let (effects, context) = match self.effects() {
            Ok(effects) => effects,
            Err(unavailable) => return unavailable,
        };
        let result = (|| {
            let target = request
                .target
                .as_ref()
                .map(|target| resolve(target, context.trigger.as_ref(), scope))
                .transpose()?
                .map(|anchor| EffectTarget::Key(anchor.key_ref()));
            let clear = match &request.instance {
                Some(text) => ClearScope::Instance(text.parse::<EffectInstanceId>()?),
                None => ClearScope::Owner,
            };
            effects
                .handle
                .clear(&context.owner(plugin.as_str()), target, clear)
        })();
        log(plugin, "keyEffect.clear", result.as_ref().err());
        match result {
            Ok(cleared) => reply(&KeyEffectClearReply { cleared }),
            Err(refusal) => refused(&refusal),
        }
    }
}

/// An invocation's key effects: the agent's, the plugin, and what the
/// engine knows of its run. Dropping it ends the invocation's owner if the
/// invocation started (a run's owner lives on until the run ends), so the
/// cleanup never depends on an answer being delivered.
pub(crate) struct InvocationEffects {
    effects: Arc<PluginKeyEffects>,
    plugin: String,
    context: EffectContext,
    started: bool,
}

impl Drop for InvocationEffects {
    fn drop(&mut self) {
        if self.started {
            self.effects.invocation_ended(&self.plugin, &self.context);
        }
    }
}

fn reply(value: &impl serde::Serialize) -> CallResult {
    serde_json::to_value(value).map_or_else(
        |e| CallResult::error(CallErrorCode::Failed, e.to_string()),
        CallResult::Ok,
    )
}

/// The operation and its outcome code, never the effect or the key.
fn log(plugin: &PluginId, op: &'static str, refusal: Option<&EffectRefusal>) {
    match refusal {
        None => debug!(plugin = %plugin, op, "plugin key effect"),
        Some(refusal) => {
            debug!(plugin = %plugin, op, outcome = refusal.code(), "plugin key effect refused");
        }
    }
}

#[cfg(test)]
#[path = "key_effects_tests.rs"]
mod tests;
