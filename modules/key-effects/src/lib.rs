//! The `key-effects` feature module: Set Key Effect (`key-effects.set`) and
//! Clear Key Effect (`key-effects.clear`), which change how a key looks for
//! a while without changing its configuration (`docs/key-effects.md`).
//!
//! - **Target.** The key that started the run by default; another key of
//!   the same page by its number; or a key by its id (another run's
//!   `{{ workflow.trigger.key.id }}`). A run no key started has no
//!   trigger key: the action fails with `no-trigger-key` and never picks a
//!   key in its place.
//! - **Look.** A state (running, succeeded, failed, cancelled) of an effect
//!   profile (the built-in `builtin:terminal-status` unless another is
//!   named), or an effect written out as JSON; a colour and a duration may
//!   override the profile's.
//! - **Lifetime.** An effect belongs to the run that set it and ends with
//!   it, except a result (succeeded, failed, cancelled), which runs out its
//!   own time. A persistent effect outlives the run until it is cleared or
//!   its timeout (at most 24 hours) passes.
//! - **Privacy.** A value of a sensitive variable is never used (refused,
//!   `effect-sensitive-value`); results and logs carry ids and counts only.
//!
//! The agent draws the effects ([`deckpilot_core::key_effects`]); this
//! module only asks for them through the run's
//! [`ExecutionContext::key_effects`].

use std::collections::BTreeMap;

use deckpilot_core::graph::{ActionEffect, NodeSpec, OutputSpec, ValueKind};
use deckpilot_core::key_effects::{
    ClearScope, EffectInstanceId, EffectLayer, EffectOwner, EffectProfile, EffectRefusal,
    EffectRequest, EffectSpec, EffectState, EffectTarget, KeyAnchor, KeyEffects, Lifetime,
    ProfileLookupError, Rgb, TERMINAL_STATUS, find_profile, parse_key, profile,
};
use deckpilot_core::{
    ActionHandler, ActionParameters, ActionResult, ActionType, ActionTypeId, Capability,
    ExecutionContext, ExecutionId, FeatureModule, ModuleId, ModuleManifest, ParameterError,
    ParameterKind, ParameterSpec, ParameterValue, Portability,
};
use deckpilot_device::ControlId;

pub const MODULE_ID: &str = "key-effects";
/// Set Key Effect.
pub const SET: &str = "key-effects.set";
/// Clear Key Effect.
pub const CLEAR: &str = "key-effects.clear";

/// Parameter keys.
pub mod params {
    /// `trigger` (default), `layoutKey`, `key`; Clear also `any`.
    pub const TARGET: &str = "target";
    /// The key's number on the trigger key's page (`layoutKey`).
    pub const KEY_INDEX: &str = "keyIndex";
    /// A key id (`key`), e.g. `{{ workflow.trigger.key.id }}` of a run.
    pub const KEY: &str = "key";
    pub const PROFILE: &str = "profile";
    pub const STATE: &str = "state";
    /// An effect written out (JSON), instead of the profile's.
    pub const EFFECT: &str = "effect";
    pub const COLOR: &str = "color";
    pub const DURATION_MS: &str = "durationMs";
    /// `status`, `activity`, `completion`; derived from the state when
    /// absent.
    pub const LAYER: &str = "layer";
    /// `run` (default) or `persistent`.
    pub const LIFETIME: &str = "lifetime";
    pub const TIMEOUT_MS: &str = "timeoutMs";
    /// An instance (`fx-<n>`) to clear.
    pub const INSTANCE: &str = "instance";
    /// `run` (default), `workflow`, `all`.
    pub const SCOPE: &str = "scope";
}

/// Stable error codes of the module, besides the engine's
/// ([`EffectRefusal::code`]: `no-trigger-key`, `effect-invalid`,
/// `effect-limit`, …) and the profiles' (`effect-profile-unknown`).
pub mod codes {
    /// No key effects here (the action does not run in the agent).
    pub const UNAVAILABLE: &str = "key-effects-unavailable";
    /// A value of a sensitive variable would become part of an effect.
    pub const SENSITIVE_VALUE: &str = "effect-sensitive-value";
    /// Outside a workflow run nothing would keep the effect: it would end
    /// at once.
    pub const NEEDS_RUN: &str = "effect-needs-run";
}

/// Longest effect written out, in characters.
pub const MAX_EFFECT_JSON: usize = 2_000;

/// # Panics
///
/// Never: the identifier is a valid constant.
pub fn module_id() -> ModuleId {
    ModuleId::new(MODULE_ID).expect("the module id is valid")
}

/// # Panics
///
/// Never: the identifier is a valid constant.
pub fn set_id() -> ActionTypeId {
    ActionTypeId::new(SET).expect("the action type id is valid")
}

/// # Panics
///
/// Never: the identifier is a valid constant.
pub fn clear_id() -> ActionTypeId {
    ActionTypeId::new(CLEAR).expect("the action type id is valid")
}

#[derive(Debug)]
pub struct KeyEffectsModule {
    manifest: ModuleManifest,
}

impl KeyEffectsModule {
    pub fn new() -> Self {
        Self {
            manifest: ModuleManifest {
                id: module_id(),
                version: env!("CARGO_PKG_VERSION").into(),
                name: "Key Effects".into(),
                description: "Changes how a key looks for a while (a pulsing or flashing \
                              border) from workflows and keys, without changing its \
                              configuration."
                    .into(),
                platforms: Vec::new(),
                pages: Vec::new(),
                capabilities: vec![Capability::KeyEffects],
                config: Vec::new(),
                dependencies: Vec::new(),
                enabled_by_default: true,
                portability: Portability {
                    version: 1,
                    settings: BTreeMap::new(),
                },
                migrations: Vec::new(),
                windows: Vec::new(),
                variables: Vec::new(),
            },
        }
    }
}

impl Default for KeyEffectsModule {
    fn default() -> Self {
        Self::new()
    }
}

impl FeatureModule for KeyEffectsModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn action_handlers(&self, _: &ActionParameters) -> Vec<Box<dyn ActionHandler>> {
        vec![Box::new(SetEffect::new()), Box::new(ClearEffect::new())]
    }
}

fn parameter(key: &str, label: &str, kind: ParameterKind, description: &str) -> ParameterSpec {
    ParameterSpec {
        key: key.into(),
        label: label.into(),
        description: Some(description.into()),
        kind,
        required: false,
        default: None,
    }
}

fn choice(options: &[&str]) -> ParameterKind {
    ParameterKind::Choice {
        options: options.iter().map(|&o| o.to_owned()).collect(),
    }
}

/// The target parameters; `any` is Clear's.
fn target_parameters(clear: bool) -> Vec<ParameterSpec> {
    let mut options = vec!["trigger", "layoutKey", "key"];
    if clear {
        options.push("any");
    }
    vec![
        parameter(
            params::TARGET,
            "Key",
            choice(&options),
            if clear {
                "trigger: the key that started the run (the default; with an Instance, any \
                 key). layoutKey: another key of that page, by its number. key: a key by its \
                 id, such as another run's {{ workflow.trigger.key.id }}. any: every key."
            } else {
                "trigger: the key that started the run (the default). layoutKey: another key \
                 of that page, by its number. key: a key by its id, such as another run's \
                 {{ workflow.trigger.key.id }}. A run no key started has no trigger key: the \
                 action fails, it never picks another key."
            },
        ),
        parameter(
            params::KEY_INDEX,
            "Key number",
            ParameterKind::Integer {
                min: Some(0),
                max: Some(255),
            },
            "For layoutKey: the key's number on the page, from 0.",
        ),
        parameter(
            params::KEY,
            "Key id",
            ParameterKind::Text {
                multiline: false,
                max_length: Some(deckpilot_core::key_effects::MAX_KEY_REF),
            },
            "For key: the key's id, from a variable such as {{ workflow.trigger.key.id }}; \
             never typed by hand.",
        ),
    ]
}

/// `key-effects.set`.
#[derive(Debug)]
pub struct SetEffect {
    definition: ActionType,
}

impl SetEffect {
    #[allow(clippy::too_many_lines)] // One entry per parameter.
    pub fn new() -> Self {
        let mut parameters = target_parameters(false);
        parameters.extend([
            ParameterSpec {
                required: true,
                default: Some(ParameterValue::Choice(EffectState::Running.as_str().into())),
                ..parameter(
                    params::STATE,
                    "State",
                    choice(&["running", "succeeded", "failed", "cancelled"]),
                    "Which of the profile's effects: running (until the run ends or the \
                     effect is cleared), or a result (succeeded, failed, cancelled), which \
                     ends by itself and replaces this run's running effect on the key.",
                )
            },
            parameter(
                params::PROFILE,
                "Profile",
                ParameterKind::Text {
                    multiline: false,
                    max_length: Some(profile::MAX_PROFILE_ID),
                },
                "The key appearance profile; builtin:terminal-status (yellow pulse, 5 green \
                 or red flashes, 2 grey when cancelled) when empty.",
            ),
            parameter(
                params::COLOR,
                "Colour",
                ParameterKind::Text {
                    multiline: false,
                    max_length: Some(7),
                },
                "Instead of the effect's colour: #rrggbb.",
            ),
            parameter(
                params::DURATION_MS,
                "Duration (ms)",
                ParameterKind::Integer {
                    min: Some(200),
                    max: Some(86_400_000),
                },
                "A pulse or a steady border ends by itself after this long (a flash ends \
                 after its flashes).",
            ),
            parameter(
                params::EFFECT,
                "Effect (JSON)",
                ParameterKind::Code {
                    language: "json".into(),
                    max_length: Some(MAX_EFFECT_JSON),
                },
                "Advanced: an effect written out instead of the profile's, e.g. \
                 {\"type\":\"flash\",\"color\":\"#22c55e\",\"count\":3,\"onMs\":120,\
                 \"offMs\":120,\"thickness\":6,\"radius\":8}.",
            ),
            parameter(
                params::LAYER,
                "Layer",
                choice(&["status", "activity", "completion"]),
                "Which effects it shows over: status < activity < completion. From the state \
                 when empty: running is an activity, a result a completion.",
            ),
            parameter(
                params::LIFETIME,
                "Lifetime",
                choice(&["run", "persistent"]),
                "run (the default): the effect ends with the run (a result runs out its own \
                 time). persistent: it stays after the run until cleared or its timeout.",
            ),
            parameter(
                params::TIMEOUT_MS,
                "Timeout (ms)",
                ParameterKind::Integer {
                    min: Some(1_000),
                    max: Some(86_400_000),
                },
                "For a persistent effect (required): it ends after this long, at most 24 \
                 hours.",
            ),
        ]);
        Self {
            definition: ActionType {
                editor_navigation: None,
                title: None,
                id: set_id(),
                name: "Set Key Effect".into(),
                description: "Shows an effect on a key for a while (a pulsing or flashing \
                              border), by default on the key that started the run. The \
                              key's configuration is not changed."
                    .into(),
                category: "Key Effects".into(),
                parameters,
                requires_project: false,
                deprecated: false,
                controls: Some(deckpilot_core::ActionControls::keys()),
                contexts: Some(contexts()),
                node: NodeSpec {
                    icon: Some("sparkles".into()),
                    outputs: vec![OutputSpec::new(
                        "instance",
                        "Effect instance",
                        ValueKind::Text,
                    )],
                    timeout_ms: 5_000,
                    retry_safe: true,
                    idempotent: false,
                    effect: ActionEffect::Opens,
                    ..NodeSpec::default()
                },
            },
        }
    }
}

impl Default for SetEffect {
    fn default() -> Self {
        Self::new()
    }
}

fn contexts() -> deckpilot_core::ActionContexts {
    deckpilot_core::ActionContexts::of([
        deckpilot_core::ActionContext::Key,
        deckpilot_core::ActionContext::Gesture,
        deckpilot_core::ActionContext::Sequence,
        deckpilot_core::ActionContext::Workflow,
    ])
}

/// `key-effects.clear`.
#[derive(Debug)]
pub struct ClearEffect {
    definition: ActionType,
}

impl ClearEffect {
    pub fn new() -> Self {
        let mut parameters = target_parameters(true);
        parameters.extend([
            parameter(
                params::INSTANCE,
                "Instance",
                ParameterKind::Text {
                    multiline: false,
                    max_length: Some(32),
                },
                "One effect, by the instance a Set Key Effect step output \
                 ({{ steps.<step>.output.instance }}); only this run's.",
            ),
            parameter(
                params::SCOPE,
                "Whose effects",
                choice(&["run", "workflow", "all"]),
                "run (the default): this run's. workflow: those of every run of this \
                 workflow. all: every effect on the key, whoever set it (also the automatic \
                 feedback of Run in terminal).",
            ),
        ]);
        Self {
            definition: ActionType {
                editor_navigation: None,
                title: None,
                id: clear_id(),
                name: "Clear Key Effect".into(),
                description: "Ends effects on a key, by default this run's on the key that \
                              started it; the key shows its own look again."
                    .into(),
                category: "Key Effects".into(),
                parameters,
                requires_project: false,
                deprecated: false,
                controls: Some(deckpilot_core::ActionControls::keys()),
                contexts: Some(contexts()),
                node: NodeSpec {
                    icon: Some("x".into()),
                    outputs: vec![OutputSpec::new(
                        "cleared",
                        "Effects ended",
                        ValueKind::Integer,
                    )],
                    timeout_ms: 5_000,
                    retry_safe: true,
                    idempotent: true,
                    effect: ActionEffect::Opens,
                    ..NodeSpec::default()
                },
            },
        }
    }
}

impl Default for ClearEffect {
    fn default() -> Self {
        Self::new()
    }
}

/// A target as configured, before the run's trigger key is known.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Trigger,
    LayoutKey(u16),
    Key(KeyAnchor),
    Any,
}

fn invalid(key: &str, reason: impl Into<String>) -> ParameterError {
    ParameterError::Invalid {
        key: key.into(),
        reason: reason.into(),
    }
}

/// Literal text of `key`, if it is literal (references are checked when
/// the action runs).
fn literal<'p>(parameters: &'p ActionParameters, key: &str) -> Option<&'p str> {
    parameters
        .text(key)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn is_reference(parameters: &ActionParameters, key: &str) -> bool {
    parameters.get(key).is_some_and(|v| !v.is_literal())
}

/// Whether the target comes from a variable or another step (checked when
/// the action runs).
fn target_resolved_later(parameters: &ActionParameters) -> bool {
    [params::TARGET, params::KEY_INDEX, params::KEY]
        .iter()
        .any(|key| is_reference(parameters, key))
}

/// The configured target; `default` when none is chosen.
fn target(
    parameters: &ActionParameters,
    clear: bool,
    default: Target,
) -> Result<Target, ParameterError> {
    let Some(kind) = literal(parameters, params::TARGET) else {
        return Ok(default);
    };
    match kind {
        "trigger" => Ok(Target::Trigger),
        "layoutKey" => {
            let index = parameters
                .integer(params::KEY_INDEX)
                .ok_or_else(|| invalid(params::KEY_INDEX, "choose the key's number"))?;
            u16::try_from(index)
                .map(Target::LayoutKey)
                .map_err(|_| invalid(params::KEY_INDEX, "a key number is 0 to 255"))
        }
        "key" => {
            let text = literal(parameters, params::KEY)
                .ok_or_else(|| invalid(params::KEY, "give the key's id"))?;
            parse_key(text)
                .map(Target::Key)
                .map_err(|_| invalid(params::KEY, "this is not a key id"))
        }
        "any" if clear => Ok(Target::Any),
        other => Err(invalid(
            params::TARGET,
            format!("“{other}” is not a key choice"),
        )),
    }
}

/// The key `target` means in this run: never one the run did not name.
fn resolve(
    target: &Target,
    context: &ExecutionContext<'_>,
) -> Result<Option<KeyAnchor>, ActionResult> {
    let trigger = || {
        context.trigger_key().ok_or_else(|| {
            refused(&EffectRefusal::NoTriggerKey).with_message(
                "no key started this run, so it has no trigger key; choose the key \
                 explicitly (Key: key, with a key id)",
            )
        })
    };
    Ok(match target {
        Target::Trigger => Some(trigger()?),
        Target::LayoutKey(index) => Some(KeyAnchor {
            control: ControlId::Key { index: *index },
            ..trigger()?
        }),
        Target::Key(anchor) => Some(anchor.clone()),
        Target::Any => None,
    })
}

fn refused(refusal: &EffectRefusal) -> ActionResult {
    ActionResult::error(refusal.code(), refusal.to_string())
}

trait WithMessage {
    fn with_message(self, message: &str) -> Self;
}

impl WithMessage for ActionResult {
    fn with_message(mut self, message: &str) -> Self {
        message.clone_into(&mut self.message);
        self
    }
}

fn configuration(error: &ParameterError) -> ActionResult {
    ActionResult::error(
        deckpilot_core::key_effects::EffectError::CODE,
        error.to_string(),
    )
}

/// No value of a sensitive variable becomes part of an effect, its target
/// or its id; nothing of the value is said.
fn no_sensitive(context: &ExecutionContext<'_>, keys: &[&str]) -> Result<(), ActionResult> {
    let Some(provenance) = context.provenance() else {
        return Ok(());
    };
    match keys
        .iter()
        .find(|key| provenance.interpolation(key).is_some_and(|i| i.sensitive))
    {
        Some(key) => Err(ActionResult::error(
            codes::SENSITIVE_VALUE,
            format!(
                "{key} takes a value of a sensitive variable, which is never part of a key effect"
            ),
        )),
        None => Ok(()),
    }
}

fn sink<'a>(context: &ExecutionContext<'a>) -> Result<&'a dyn KeyEffects, ActionResult> {
    context
        .key_effects()
        .map_err(ActionResult::from)?
        .ok_or_else(|| {
            ActionResult::error(
                codes::UNAVAILABLE,
                "key effects are shown by the DeckPilot agent only",
            )
        })
}

/// What a Set asks for, apart from its key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Look {
    spec: EffectSpec,
    layer: EffectLayer,
    lifetime: Lifetime,
}

/// A profile by its id ([`ExecutionContext::effect_profile`] when the
/// action runs; the built-in ones only when it is saved).
type Lookup<'l> = &'l dyn Fn(&str) -> Result<EffectProfile, ProfileLookupError>;

/// What a Set asks for; `checking`: when the action is saved, without the
/// user's own profiles at hand.
fn look(
    parameters: &ActionParameters,
    lookup: Lookup<'_>,
    checking: bool,
) -> Result<Look, ParameterError> {
    let state = match literal(parameters, params::STATE) {
        Some(text) => EffectState::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
            .ok_or_else(|| invalid(params::STATE, format!("“{text}” is not a state")))?,
        None => EffectState::Running,
    };
    let spec = if let Some(json) = literal(parameters, params::EFFECT) {
        serde_json::from_str::<EffectSpec>(json)
            .map_err(|_| invalid(params::EFFECT, "this is not an effect (see the example)"))?
    } else {
        let id = literal(parameters, params::PROFILE).unwrap_or(TERMINAL_STATUS);
        let profile = match (lookup(id), checking) {
            (Ok(profile), _) => profile,
            // A user's own profile is looked up when the action runs.
            (Err(ProfileLookupError::Unknown(unknown)), true) if !unknown.is_builtin() => {
                EffectProfile::terminal_status()
            }
            (Err(error), _) => return Err(invalid(params::PROFILE, error.to_string())),
        };
        *profile.spec(state).ok_or_else(|| {
            invalid(
                params::STATE,
                format!("the profile has no {} effect", state.as_str()),
            )
        })?
    };
    let spec = match literal(parameters, params::COLOR) {
        Some(text) => spec.with_color(
            Rgb::parse(text).ok_or_else(|| invalid(params::COLOR, "a colour is #rrggbb"))?,
        ),
        None => spec,
    };
    let spec = match parameters.integer(params::DURATION_MS) {
        None => spec,
        Some(ms) => {
            let ms = u32::try_from(ms)
                .map_err(|_| invalid(params::DURATION_MS, "200 to 86400000 ms"))?;
            let mut spec = spec;
            match &mut spec {
                EffectSpec::Pulse { timeout_ms, .. } => *timeout_ms = Some(ms),
                EffectSpec::Solid { duration_ms, .. } => *duration_ms = Some(ms),
                EffectSpec::Flash { .. } => {
                    return Err(invalid(
                        params::DURATION_MS,
                        "a flash ends after its flashes; a duration is for a pulse or a \
                         steady border",
                    ));
                }
            }
            spec
        }
    };
    spec.validate()
        .map_err(|e| invalid(params::EFFECT, e.to_string()))?;
    let layer = match literal(parameters, params::LAYER) {
        None => state.layer(),
        Some("status") => EffectLayer::Status,
        Some("activity") => EffectLayer::Activity,
        Some("completion") => EffectLayer::Completion,
        Some(other) => return Err(invalid(params::LAYER, format!("“{other}” is not a layer"))),
    };
    let lifetime = match literal(parameters, params::LIFETIME) {
        None | Some("run") => Lifetime::Scoped,
        Some("persistent") => {
            let timeout = parameters.integer(params::TIMEOUT_MS).ok_or_else(|| {
                invalid(params::TIMEOUT_MS, "a persistent effect needs a timeout")
            })?;
            Lifetime::Persistent {
                timeout_ms: u32::try_from(timeout)
                    .map_err(|_| invalid(params::TIMEOUT_MS, "1000 to 86400000 ms"))?,
            }
        }
        Some(other) => {
            return Err(invalid(
                params::LIFETIME,
                format!("“{other}” is not a lifetime"),
            ));
        }
    };
    if layer == EffectLayer::Completion && lifetime == Lifetime::Scoped && !spec.is_bounded() {
        return Err(invalid(
            params::DURATION_MS,
            "a result must end by itself: give it a duration, or make it persistent",
        ));
    }
    Ok(Look {
        spec,
        layer,
        lifetime,
    })
}

/// Who owns what an action sets: its run, or, outside a run (a key's own
/// action), the press itself, which ends when the action does.
fn owner(context: &ExecutionContext<'_>) -> (EffectOwner, bool) {
    match context.execution() {
        Some(run) => (EffectOwner::Execution(run), true),
        None => (EffectOwner::Execution(ExecutionId::new()), false),
    }
}

const SET_KEYS: &[&str] = &[
    params::TARGET,
    params::KEY_INDEX,
    params::KEY,
    params::STATE,
    params::PROFILE,
    params::COLOR,
    params::DURATION_MS,
    params::EFFECT,
    params::LAYER,
    params::LIFETIME,
    params::TIMEOUT_MS,
];

impl SetEffect {
    fn run(
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<ActionResult, ActionResult> {
        no_sensitive(context, SET_KEYS)?;
        let effects = sink(context)?;
        let target = target(parameters, false, Target::Trigger).map_err(|e| configuration(&e))?;
        // The profile is looked up once (a delete meanwhile cannot change
        // what this run sees); one that does not exist (deleted, or from a
        // newer DeckPilot) fails clearly, and no look is invented.
        let profile = literal(parameters, params::EFFECT).is_none().then(|| {
            context.effect_profile(literal(parameters, params::PROFILE).unwrap_or(TERMINAL_STATUS))
        });
        if let Some(Err(missing @ ProfileLookupError::Unknown(_))) = &profile {
            return Err(ActionResult::error(missing.code(), missing.to_string()));
        }
        let look = look(
            parameters,
            &|id| {
                profile
                    .clone()
                    .unwrap_or_else(|| context.effect_profile(id))
            },
            false,
        )
        .map_err(|e| configuration(&e))?;
        let anchor = resolve(&target, context)?.expect("a set has a key");
        let (owner, in_run) = owner(context);
        if !in_run && look.lifetime == Lifetime::Scoped && look.layer != EffectLayer::Completion {
            return Err(ActionResult::error(
                codes::NEEDS_RUN,
                "outside a workflow run this effect would end at once: choose a result \
                 (succeeded, failed, cancelled), or make it persistent with a timeout",
            ));
        }
        if !in_run {
            effects.begin(&owner, None);
        }
        let result = effects.set(EffectRequest {
            owner: owner.clone(),
            target: EffectTarget::Key(anchor.key_ref()),
            spec: look.spec,
            layer: look.layer,
            lifetime: look.lifetime,
        });
        if !in_run {
            // The press is over: what lasts is a result or a persistent
            // effect, never an effect nobody ends.
            effects.end(&owner);
        }
        let instance = result.map_err(|refusal| refused(&refusal))?;
        let place = match target {
            Target::Trigger => "the key that started the run",
            _ => "the key",
        };
        Ok(
            ActionResult::success(format!("key effect {instance} shows on {place}"))
                .with_data("instance", instance.to_string()),
        )
    }

    fn check(parameters: &ActionParameters) -> Vec<ParameterError> {
        let mut problems = Vec::new();
        if !target_resolved_later(parameters)
            && let Err(problem) = target(parameters, false, Target::Trigger)
        {
            problems.push(problem);
        }
        // Checked as saved only when nothing in it is resolved later.
        let resolved_later = [
            params::STATE,
            params::PROFILE,
            params::COLOR,
            params::DURATION_MS,
            params::EFFECT,
            params::LAYER,
            params::LIFETIME,
            params::TIMEOUT_MS,
        ]
        .iter()
        .any(|key| is_reference(parameters, key));
        if !resolved_later && let Err(problem) = look(parameters, &find_profile, true) {
            problems.push(problem);
        }
        problems
    }
}

impl ActionHandler for SetEffect {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn validate(&self, parameters: &ActionParameters) -> Vec<ParameterError> {
        Self::check(parameters)
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        Self::run(parameters, context).unwrap_or_else(|failure| failure)
    }
}

impl ClearEffect {
    fn run(
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> Result<ActionResult, ActionResult> {
        no_sensitive(
            context,
            &[
                params::TARGET,
                params::KEY_INDEX,
                params::KEY,
                params::INSTANCE,
                params::SCOPE,
            ],
        )?;
        let effects = sink(context)?;
        let (instance, scope) = scope(parameters).map_err(|e| configuration(&e))?;
        // One instance is found wherever it is, unless a key is chosen.
        let default = if instance.is_some() {
            Target::Any
        } else {
            Target::Trigger
        };
        let target = target(parameters, true, default).map_err(|e| configuration(&e))?;
        let anchor = resolve(&target, context)?;
        let (owner, _) = owner(context);
        let cleared = effects
            .clear(
                &owner,
                anchor.map(|anchor| EffectTarget::Key(anchor.key_ref())),
                scope,
            )
            .map_err(|refusal| refused(&refusal))?;
        Ok(ActionResult::success(match cleared {
            0 => "no key effect to clear".to_owned(),
            1 => "1 key effect cleared".to_owned(),
            n => format!("{n} key effects cleared"),
        })
        .with_data("cleared", cleared.to_string()))
    }
}

/// The instance and whose effects a clear stops.
fn scope(
    parameters: &ActionParameters,
) -> Result<(Option<EffectInstanceId>, ClearScope), ParameterError> {
    let instance = literal(parameters, params::INSTANCE)
        .map(|text| {
            text.parse::<EffectInstanceId>()
                .map_err(|_| invalid(params::INSTANCE, "an instance is fx-<number>"))
        })
        .transpose()?;
    let scope = match (instance, literal(parameters, params::SCOPE)) {
        (Some(id), None | Some("run")) => ClearScope::Instance(id),
        (Some(_), Some(_)) => {
            return Err(invalid(
                params::SCOPE,
                "one instance is this run's: leave Whose effects empty",
            ));
        }
        (None, None | Some("run")) => ClearScope::Owner,
        (None, Some("workflow")) => ClearScope::Workflow,
        (None, Some("all")) => ClearScope::All,
        (None, Some(other)) => {
            return Err(invalid(params::SCOPE, format!("“{other}” is not a choice")));
        }
    };
    Ok((instance, scope))
}

impl ActionHandler for ClearEffect {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn validate(&self, parameters: &ActionParameters) -> Vec<ParameterError> {
        let mut problems = Vec::new();
        if !target_resolved_later(parameters)
            && let Err(problem) = target(parameters, true, Target::Trigger)
        {
            problems.push(problem);
        }
        if !is_reference(parameters, params::INSTANCE)
            && let Err(problem) = scope(parameters)
        {
            problems.push(problem);
        }
        problems
    }

    fn execute(
        &self,
        parameters: &ActionParameters,
        context: &ExecutionContext<'_>,
    ) -> ActionResult {
        Self::run(parameters, context).unwrap_or_else(|failure| failure)
    }
}

#[cfg(test)]
mod tests;
