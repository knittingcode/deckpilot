//! Who shows which effect on which key: targets, owners, priorities and
//! limits, with the time injected (`docs/key-effects.md`).
//!
//! The rules, deterministic and independent of timing between threads:
//!
//! 1. **Anchor.** An effect is anchored to `(device, layout, page,
//!    control)` when it is set. It is drawn only while that device shows
//!    that layout and page (and is unlocked); otherwise it is hidden and
//!    its clock runs on. A page switch never moves it to another key.
//! 2. **Ordering.** Each owner gets a sequence number when it starts
//!    ([`EffectRegistry::begin`], or its first effect); each effect one
//!    when it is set. On a key, the one effect drawn is the greatest
//!    `(layer, owner sequence, set sequence)` among the unfinished ones
//!    ([`drawn`]). Effects never stack.
//! 3. **Replacement.** A new effect of the same owner, key and layer
//!    replaces the old one.
//! 4. **Completion.** An effect on the completion layer also stops the
//!    same owner's activity effect on that key, never another owner's.
//! 5. **Clear.** An owner clears its own effects; clearing all effects of
//!    a workflow or of a key is for the user's own workflows only, never
//!    for plugins.
//! 6. **Owner end.** Its scoped effects stop, except completion effects,
//!    which end by themselves (they must be bounded). Persistent effects
//!    end when cleared or at their timeout. Nothing is stored: an agent
//!    restart clears everything.
//! 7. **Limits.** Per key, owner, plugin, device and in all, and a rate
//!    for plugins ([`EffectLimits`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use deckpilot_device::{ControlId, DeviceId, DeviceModelId};
use thiserror::Error;

use super::spec::{EffectError, EffectSpec, bounds, check};
use super::timing::{self, Overlay, Sample};
use crate::{ExecutionId, LayoutId, PageId, WorkflowId};

/// A key on a device, in the layout and page it was set in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyAnchor {
    pub device: DeviceId,
    pub layout: LayoutId,
    pub page: PageId,
    pub control: ControlId,
}

impl KeyAnchor {
    pub fn key_ref(&self) -> KeyRef {
        KeyRef(self.clone())
    }
}

/// A [`KeyAnchor`] as text, `dk1:<model>#<serial>/<layout>/<page>/<kind>-<index>`:
/// what workflows pass around (e.g. another run's trigger key). Opaque to
/// users, who never type it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyRef(KeyAnchor);

/// Longest [`KeyRef`] text accepted.
pub const MAX_KEY_REF: usize = 256;

const KEY_REF_PREFIX: &str = "dk1:";

impl KeyRef {
    pub fn anchor(&self) -> &KeyAnchor {
        &self.0
    }
}

impl fmt::Display for KeyRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let anchor = &self.0;
        let (kind, index) = match anchor.control {
            ControlId::Key { index } => ("key", index),
            ControlId::Encoder { index } => ("encoder", u16::from(index)),
            ControlId::TouchZone { index } => ("touch", u16::from(index)),
        };
        write!(
            f,
            "{KEY_REF_PREFIX}{}/{}/{}/{kind}-{index}",
            anchor.device, anchor.layout, anchor.page
        )
    }
}

impl FromStr for KeyRef {
    type Err = EffectRefusal;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || EffectRefusal::InvalidTarget;
        if text.len() > MAX_KEY_REF || text.chars().any(char::is_control) {
            return Err(invalid());
        }
        let rest = text.strip_prefix(KEY_REF_PREFIX).ok_or_else(invalid)?;
        let mut parts = rest.rsplitn(4, '/');
        let (Some(control), Some(page), Some(layout), Some(device)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid());
        };
        let (kind, index) = control.split_once('-').ok_or_else(invalid)?;
        let control = match kind {
            "key" => ControlId::Key {
                index: index.parse().map_err(|_| invalid())?,
            },
            "encoder" => ControlId::Encoder {
                index: index.parse().map_err(|_| invalid())?,
            },
            "touch" => ControlId::TouchZone {
                index: index.parse().map_err(|_| invalid())?,
            },
            _ => return Err(invalid()),
        };
        let (model, serial) = device.split_once('#').ok_or_else(invalid)?;
        if model.is_empty() || serial.is_empty() {
            return Err(invalid());
        }
        Ok(Self(KeyAnchor {
            device: DeviceId {
                model: DeviceModelId::new(model),
                serial: serial.to_owned(),
            },
            layout: layout.parse().map_err(|_| invalid())?,
            page: page.parse().map_err(|_| invalid())?,
            control,
        }))
    }
}

/// Where an effect goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectTarget {
    /// The key that started the run; refused (`no-trigger-key`) without one.
    Trigger,
    /// Another key of the trigger's device, layout and page.
    LayoutKey { index: u16 },
    /// Any key, by reference.
    Key(KeyRef),
}

impl EffectTarget {
    /// The key meant, given the key that started the run (if a key did).
    pub fn resolve(&self, trigger: Option<&KeyAnchor>) -> Result<KeyAnchor, EffectRefusal> {
        match self {
            Self::Trigger => trigger.cloned().ok_or(EffectRefusal::NoTriggerKey),
            Self::LayoutKey { index } => {
                let trigger = trigger.ok_or(EffectRefusal::NoTriggerKey)?;
                Ok(KeyAnchor {
                    control: ControlId::Key { index: *index },
                    ..trigger.clone()
                })
            }
            Self::Key(key) => Ok(key.anchor().clone()),
        }
    }
}

/// One effect set on a key; never reused while the agent runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EffectInstanceId(pub u64);

impl fmt::Display for EffectInstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fx-{}", self.0)
    }
}

impl FromStr for EffectInstanceId {
    type Err = EffectRefusal;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.strip_prefix("fx-")
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse().ok())
            .map(Self)
            .ok_or(EffectRefusal::InvalidTarget)
    }
}

/// Who set an effect.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EffectOwner {
    /// A workflow run (a Set Key Effect node).
    Execution(ExecutionId),
    /// The automatic feedback of a terminal session (system-owned).
    Session(u64),
    /// A plugin, in one of its invocations or none.
    Plugin {
        plugin: String,
        execution: Option<ExecutionId>,
    },
}

impl EffectOwner {
    fn plugin(&self) -> Option<&str> {
        match self {
            Self::Plugin { plugin, .. } => Some(plugin),
            _ => None,
        }
    }

    fn same_holder(&self, other: &Self) -> bool {
        match (self.plugin(), other.plugin()) {
            (Some(a), Some(b)) => a == b,
            _ => self == other,
        }
    }
}

/// Which effects win on a key, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EffectLayer {
    /// A lasting status.
    Status = 0,
    /// What is happening now (a running command).
    Activity = 1,
    /// How something ended (a short flash).
    Completion = 2,
}

/// How long an effect may outlive its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifetime {
    /// Until its owner ends (completion effects run out their own time).
    Scoped,
    /// Until cleared or `timeout_ms` passed, whatever the owner does.
    Persistent { timeout_ms: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectRequest {
    pub owner: EffectOwner,
    pub target: EffectTarget,
    pub spec: EffectSpec,
    pub layer: EffectLayer,
    pub lifetime: Lifetime,
}

/// Which effects a clear stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearScope {
    /// That one, if it is the caller's.
    Instance(EffectInstanceId),
    /// The caller's (on the target, if one is given).
    Owner,
    /// Those of every run of the caller's workflow; workflow runs only.
    Workflow,
    /// Everyone's; workflow runs only, never plugins.
    All,
}

/// Why a request was refused. [`EffectRefusal::code`] is stable.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EffectRefusal {
    #[error("{0}")]
    Invalid(#[from] EffectError),
    #[error("the key reference is not valid")]
    InvalidTarget,
    #[error("too many key effects")]
    Limit,
    #[error("key effects are requested too often")]
    Rate,
    #[error("this key may not be changed")]
    TargetNotPermitted,
    #[error("the run was not started by a key")]
    NoTriggerKey,
    #[error("the owner of this effect has ended")]
    OwnerEnded,
}

impl EffectRefusal {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) | Self::InvalidTarget => EffectError::CODE,
            Self::Limit => "effect-limit",
            Self::Rate => "effect-rate",
            Self::TargetNotPermitted => "effect-target-not-permitted",
            Self::NoTriggerKey => "no-trigger-key",
            Self::OwnerEnded => "effect-owner-ended",
        }
    }
}

/// What starts and stops key effects: implemented by the agent, handed to
/// actions (`ExecutionContext`) and the plugin host. Never blocks beyond
/// one short lock; drawing happens elsewhere.
pub trait KeyEffects: Send + Sync {
    /// `owner` starts now (its effects rank by this moment); `workflow`:
    /// the workflow a run belongs to, for [`ClearScope::Workflow`].
    fn begin(&self, owner: &EffectOwner, workflow: Option<WorkflowId>);
    fn set(&self, request: EffectRequest) -> Result<EffectInstanceId, EffectRefusal>;
    /// Returns how many effects stopped.
    fn clear(
        &self,
        owner: &EffectOwner,
        target: Option<EffectTarget>,
        scope: ClearScope,
    ) -> Result<u32, EffectRefusal>;
    /// `owner` ended (finished, failed, cancelled, crashed).
    fn end(&self, owner: &EffectOwner);
}

/// The order of effects on one key: the greatest is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rank {
    pub layer: EffectLayer,
    pub owner: u64,
    pub set: u64,
}

/// An effect as the animator sees it: what, since when (on the
/// animator's clock), and how it ranks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScheduledEffect {
    pub instance: EffectInstanceId,
    pub spec: EffectSpec,
    pub started: Duration,
    pub rank: Rank,
    /// When it ends: its spec's end or a persistent timeout, the sooner.
    pub ends: Option<Duration>,
}

impl ScheduledEffect {
    fn elapsed_ms(&self, now: Duration) -> u64 {
        u64::try_from(now.saturating_sub(self.started).as_millis()).unwrap_or(u64::MAX)
    }

    pub fn sample(&self, now: Duration) -> Sample {
        if self.ends.is_some_and(|ends| now >= ends) {
            return Sample::Finished;
        }
        timing::sample(&self.spec, self.elapsed_ms(now))
    }

    /// When its sample changes next after `now` (on the animator's clock).
    pub fn next_change(&self, now: Duration, min_interval_ms: u32) -> Option<Duration> {
        if self.ends.is_some_and(|ends| now >= ends) {
            return None;
        }
        let next = timing::next_change_ms(&self.spec, self.elapsed_ms(now), min_interval_ms)
            .map(|ms| self.started + Duration::from_millis(ms));
        match (next, self.ends) {
            (Some(next), Some(ends)) => Some(next.min(ends)),
            (next, ends) => next.or(ends),
        }
    }
}

/// The effect drawn on a key at `now` and what it draws: the greatest
/// rank among those not finished.
pub fn drawn(effects: &[ScheduledEffect], now: Duration) -> Option<(EffectInstanceId, Overlay)> {
    let effect = top(effects, now)?;
    match effect.sample(now) {
        Sample::Show(Some(overlay)) => Some((effect.instance, overlay)),
        Sample::Show(None) | Sample::Finished => None,
    }
}

/// The effect on top at `now`, drawn or between flashes; `None` when all
/// are finished.
pub fn top(effects: &[ScheduledEffect], now: Duration) -> Option<&ScheduledEffect> {
    effects
        .iter()
        .filter(|effect| effect.sample(now) != Sample::Finished)
        .max_by_key(|effect| effect.rank)
}

/// Resource bounds (`docs/key-effects.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectLimits {
    /// On one key (hidden ones included). Over it the lowest is evicted,
    /// or, for a plugin, the request refused.
    pub per_key: usize,
    pub per_owner: usize,
    pub per_plugin: usize,
    pub per_device: usize,
    pub total: usize,
    /// Sets and clears a second per plugin, and how many at once.
    pub plugin_rate: u32,
    pub plugin_burst: u32,
}

impl Default for EffectLimits {
    fn default() -> Self {
        Self {
            per_key: 4,
            per_owner: 16,
            per_plugin: 8,
            per_device: 32,
            total: 256,
            plugin_rate: 5,
            plugin_burst: 10,
        }
    }
}

/// Owners remembered at most; those without effects are forgotten first.
const MAX_OWNERS: usize = 1024;

#[derive(Debug, Clone)]
struct OwnerState {
    seq: u64,
    workflow: Option<WorkflowId>,
    ended: bool,
}

#[derive(Debug, Clone)]
struct Instance {
    owner: EffectOwner,
    anchor: KeyAnchor,
    spec: EffectSpec,
    layer: EffectLayer,
    lifetime: Lifetime,
    started: Duration,
    /// When it is over, if it ends by itself.
    ends: Option<Duration>,
    rank: Rank,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    at: Duration,
}

/// Which devices a change concerns: their keys are drawn again.
pub type Changed = BTreeSet<DeviceId>;

/// Every key effect of the agent. Pure: the caller passes the time (the
/// animator's clock) and redraws the devices returned.
#[derive(Debug, Default)]
pub struct EffectRegistry {
    limits: EffectLimits,
    next_instance: u64,
    next_seq: u64,
    owners: BTreeMap<EffectOwner, OwnerState>,
    instances: BTreeMap<EffectInstanceId, Instance>,
    buckets: BTreeMap<String, Bucket>,
}

impl EffectRegistry {
    pub fn new(limits: EffectLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    fn sequence(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    /// `owner` starts now; see [`KeyEffects::begin`]. An owner already
    /// known keeps its place.
    pub fn begin(&mut self, owner: &EffectOwner, workflow: Option<WorkflowId>) {
        if let Some(state) = self.owners.get_mut(owner) {
            state.ended = false;
            if workflow.is_some() {
                state.workflow = workflow;
            }
            return;
        }
        let seq = self.sequence();
        self.owners.insert(
            owner.clone(),
            OwnerState {
                seq,
                workflow,
                ended: false,
            },
        );
        self.forget_owners();
    }

    /// `owner` ended: its scoped effects stop, but completion effects,
    /// which end by themselves.
    pub fn end(&mut self, owner: &EffectOwner, now: Duration) -> Changed {
        let mut changed = self.prune(now);
        if let Some(state) = self.owners.get_mut(owner) {
            state.ended = true;
        }
        changed.extend(
            self.remove_where(|_, instance| {
                instance.owner == *owner
                    && instance.lifetime == Lifetime::Scoped
                    && instance.layer != EffectLayer::Completion
            })
            .into_iter()
            .map(|anchor| anchor.device),
        );
        self.forget_owners();
        changed
    }

    /// Every owner of `plugin` ended (it stopped, crashed, was disabled or
    /// uninstalled).
    pub fn end_plugin(&mut self, plugin: &str, now: Duration) -> Changed {
        let owners: Vec<EffectOwner> = self
            .owners
            .keys()
            .filter(|owner| owner.plugin() == Some(plugin))
            .cloned()
            .collect();
        let mut changed = self.prune(now);
        for owner in owners {
            changed.extend(self.end(&owner, now));
        }
        // A plugin that is gone keeps nothing, persistent effects included.
        let gone = self.remove_where(|_, instance| instance.owner.plugin() == Some(plugin));
        changed.extend(gone.into_iter().map(|anchor| anchor.device));
        self.buckets.remove(plugin);
        changed
    }

    fn take_token(&mut self, owner: &EffectOwner, now: Duration) -> Result<(), EffectRefusal> {
        let Some(plugin) = owner.plugin() else {
            return Ok(());
        };
        let (rate, burst) = (
            f64::from(self.limits.plugin_rate),
            f64::from(self.limits.plugin_burst),
        );
        let bucket = self.buckets.entry(plugin.to_owned()).or_insert(Bucket {
            tokens: burst,
            at: now,
        });
        let refill = now.saturating_sub(bucket.at).as_secs_f64() * rate;
        bucket.tokens = (bucket.tokens + refill).min(burst);
        bucket.at = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(EffectRefusal::Rate)
        }
    }

    /// Starts an effect at `now`; `trigger`: the key that started the
    /// caller's run, if a key did. Returns it and the device to redraw.
    pub fn set(
        &mut self,
        request: EffectRequest,
        trigger: Option<&KeyAnchor>,
        now: Duration,
    ) -> Result<(EffectInstanceId, Changed), EffectRefusal> {
        let mut changed = self.prune(now);
        self.take_token(&request.owner, now)?;
        request.spec.validate()?;
        let anchor = request.target.resolve(trigger)?;
        let persistent = match request.lifetime {
            Lifetime::Persistent { timeout_ms } => {
                check(
                    timeout_ms,
                    &bounds::PERSISTENT_TIMEOUT_MS,
                    "timeoutMs",
                    "1000–86400000",
                )?;
                Some(Duration::from_millis(u64::from(timeout_ms)))
            }
            Lifetime::Scoped => None,
        };
        let spec_end = timing::duration_ms(&request.spec).map(Duration::from_millis);
        if request.layer == EffectLayer::Completion && persistent.is_none() && spec_end.is_none() {
            return Err(EffectError::CompletionUnbounded.into());
        }
        let owner = request.owner;
        // An ended owner sets no effect that would end with it. A plugin's
        // ended owner (its invocation or run is over, or the plugin
        // stopped) sets none at all: not even a persistent or completion
        // effect, which would outlive it.
        if self.owners.get(&owner).is_some_and(|state| state.ended)
            && (owner.plugin().is_some()
                || (request.lifetime == Lifetime::Scoped
                    && request.layer != EffectLayer::Completion))
        {
            return Err(EffectRefusal::OwnerEnded);
        }
        if !self.owners.contains_key(&owner) {
            self.begin(&owner, None);
        }
        let owner_seq = self.owners[&owner].seq;
        let rank = Rank {
            layer: request.layer,
            owner: owner_seq,
            set: self.next_seq + 1,
        };

        let removed = self.make_room(&owner, &anchor, request.layer, rank)?;
        for id in &removed {
            self.instances.remove(id);
        }
        let set_seq = self.sequence();
        debug_assert_eq!(set_seq, rank.set);
        self.next_instance += 1;
        let id = EffectInstanceId(self.next_instance);
        let ends = match (spec_end, persistent) {
            (Some(a), Some(b)) => Some(now + a.min(b)),
            (a, b) => a.or(b).map(|end| now + end),
        };
        changed.insert(anchor.device.clone());
        self.instances.insert(
            id,
            Instance {
                owner,
                anchor,
                spec: request.spec,
                layer: request.layer,
                lifetime: request.lifetime,
                started: now,
                ends,
                rank,
            },
        );
        Ok((id, changed))
    }

    /// What a new effect of `owner` on `anchor` at `layer` and `rank`
    /// stops: the one it replaces (rules 3 and 4) and, on a full key, the
    /// lowest one; refused when a limit would be exceeded.
    fn make_room(
        &self,
        owner: &EffectOwner,
        anchor: &KeyAnchor,
        layer: EffectLayer,
        rank: Rank,
    ) -> Result<BTreeSet<EffectInstanceId>, EffectRefusal> {
        // What this one replaces (rules 3 and 4).
        let mut removed: BTreeSet<EffectInstanceId> = self
            .instances
            .iter()
            .filter(|(_, instance)| {
                instance.owner == *owner
                    && instance.anchor == *anchor
                    && (instance.layer == layer
                        || (layer == EffectLayer::Completion
                            && instance.layer == EffectLayer::Activity))
            })
            .map(|(id, _)| *id)
            .collect();
        let remaining = |removed: &BTreeSet<EffectInstanceId>,
                         filter: &dyn Fn(&Instance) -> bool| {
            self.instances
                .iter()
                .filter(|(id, instance)| !removed.contains(id) && filter(instance))
                .count()
        };
        // On the key: evict the lowest, unless it outranks this one or a
        // plugin asks.
        if remaining(&removed, &|i| i.anchor == *anchor) >= self.limits.per_key {
            let lowest = self
                .instances
                .iter()
                .filter(|(id, instance)| !removed.contains(id) && instance.anchor == *anchor)
                .min_by_key(|(_, instance)| instance.rank)
                .map(|(id, instance)| (*id, instance.rank));
            match lowest {
                Some((id, lowest)) if owner.plugin().is_none() && lowest < rank => {
                    removed.insert(id);
                }
                _ => return Err(EffectRefusal::Limit),
            }
        }
        let over = match owner.plugin() {
            Some(plugin) => {
                remaining(&removed, &|i| i.owner.plugin() == Some(plugin)) >= self.limits.per_plugin
            }
            None => remaining(&removed, &|i| i.owner == *owner) >= self.limits.per_owner,
        };
        if over
            || remaining(&removed, &|i| i.anchor.device == anchor.device) >= self.limits.per_device
            || remaining(&removed, &|_| true) >= self.limits.total
        {
            return Err(EffectRefusal::Limit);
        }
        Ok(removed)
    }

    /// Stops the effects `scope` selects (on `target`, if given); see
    /// [`ClearScope`]. Returns how many and the devices to redraw.
    pub fn clear(
        &mut self,
        owner: &EffectOwner,
        target: Option<&EffectTarget>,
        trigger: Option<&KeyAnchor>,
        scope: ClearScope,
        now: Duration,
    ) -> Result<(u32, Changed), EffectRefusal> {
        let mut changed = self.prune(now);
        self.take_token(owner, now)?;
        let anchor = target.map(|target| target.resolve(trigger)).transpose()?;
        let on_target = |instance: &Instance| {
            anchor
                .as_ref()
                .is_none_or(|anchor| instance.anchor == *anchor)
        };
        let removed = match scope {
            ClearScope::Instance(wanted) => self.remove_where(|id, instance| {
                *id == wanted && instance.owner.same_holder(owner) && on_target(instance)
            }),
            ClearScope::Owner => {
                self.remove_where(|_, instance| instance.owner == *owner && on_target(instance))
            }
            ClearScope::Workflow => {
                let EffectOwner::Execution(_) = owner else {
                    return Err(EffectRefusal::TargetNotPermitted);
                };
                let Some(workflow) = self.owners.get(owner).and_then(|state| state.workflow) else {
                    return Ok((0, changed));
                };
                let runs: BTreeSet<EffectOwner> = self
                    .owners
                    .iter()
                    .filter(|(_, state)| state.workflow == Some(workflow))
                    .map(|(owner, _)| owner.clone())
                    .collect();
                self.remove_where(|_, instance| {
                    runs.contains(&instance.owner) && on_target(instance)
                })
            }
            ClearScope::All => {
                let EffectOwner::Execution(_) = owner else {
                    return Err(EffectRefusal::TargetNotPermitted);
                };
                self.remove_where(|_, instance| on_target(instance))
            }
        };
        let count = u32::try_from(removed.len()).unwrap_or(u32::MAX);
        changed.extend(removed.into_iter().map(|anchor| anchor.device));
        self.forget_owners();
        Ok((count, changed))
    }

    /// Removes the instances `filter` selects; returns their anchors.
    fn remove_where(
        &mut self,
        filter: impl Fn(&EffectInstanceId, &Instance) -> bool,
    ) -> Vec<KeyAnchor> {
        let ids: Vec<EffectInstanceId> = self
            .instances
            .iter()
            .filter(|(id, instance)| filter(id, instance))
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter()
            .filter_map(|id| self.instances.remove(&id))
            .map(|instance| instance.anchor)
            .collect()
    }

    /// Forgets effects that are over at `now`. The animator already
    /// showed the key's own look again; the devices are returned anyway.
    pub fn prune(&mut self, now: Duration) -> Changed {
        let over = self.remove_where(|_, instance| instance.ends.is_some_and(|ends| now >= ends));
        if !over.is_empty() {
            self.forget_owners();
        }
        over.into_iter().map(|anchor| anchor.device).collect()
    }

    /// Stops every effect (shutdown).
    pub fn clear_all(&mut self) -> Changed {
        let devices = self
            .instances
            .values()
            .map(|instance| instance.anchor.device.clone())
            .collect();
        self.instances.clear();
        self.owners.clear();
        self.buckets.clear();
        devices
    }

    /// Owners are remembered at most [`MAX_OWNERS`]: past it, those
    /// without effects are forgotten, ended ones first, oldest first. An
    /// ended owner is kept as long as possible (a tombstone), so a late
    /// `set` of a scoped effect is still refused (`effect-owner-ended`)
    /// rather than begun again as the newest owner.
    fn forget_owners(&mut self) {
        if self.owners.len() <= MAX_OWNERS {
            return;
        }
        let holding: BTreeSet<&EffectOwner> = self
            .instances
            .values()
            .map(|instance| &instance.owner)
            .collect();
        let mut idle: Vec<(bool, u64, EffectOwner)> = self
            .owners
            .iter()
            .filter(|(owner, _)| !holding.contains(owner))
            .map(|(owner, state)| (!state.ended, state.seq, owner.clone()))
            .collect();
        idle.sort();
        let excess = self.owners.len() - MAX_OWNERS;
        for (_, _, owner) in idle.into_iter().take(excess) {
            self.owners.remove(&owner);
        }
    }

    /// The effects of the keys of `device` while it shows `shown` (layout
    /// and page; `None`: locked, an overlay, no layout), unfinished at
    /// `now`, by control, greatest rank first.
    pub fn visible(
        &self,
        device: &DeviceId,
        shown: Option<(LayoutId, PageId)>,
        now: Duration,
    ) -> BTreeMap<ControlId, Vec<ScheduledEffect>> {
        let mut keys: BTreeMap<ControlId, Vec<ScheduledEffect>> = BTreeMap::new();
        let Some((layout, page)) = shown else {
            return keys;
        };
        for (id, instance) in &self.instances {
            let anchor = &instance.anchor;
            if anchor.device != *device
                || anchor.layout != layout
                || anchor.page != page
                || instance.ends.is_some_and(|ends| now >= ends)
            {
                continue;
            }
            keys.entry(anchor.control)
                .or_default()
                .push(ScheduledEffect {
                    instance: *id,
                    spec: instance.spec,
                    started: instance.started,
                    rank: instance.rank,
                    ends: instance.ends,
                });
        }
        for effects in keys.values_mut() {
            effects.sort_by_key(|effect| std::cmp::Reverse(effect.rank));
        }
        keys
    }

    /// How many effects there are (hidden ones included).
    pub fn len(&self) -> usize {
        self.instances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    /// How many owners are remembered.
    pub fn owners(&self) -> usize {
        self.owners.len()
    }

    /// The effects on `anchor`, greatest rank first (tests, diagnostics).
    pub fn on(&self, anchor: &KeyAnchor) -> Vec<EffectInstanceId> {
        let mut found: Vec<(Rank, EffectInstanceId)> = self
            .instances
            .iter()
            .filter(|(_, instance)| instance.anchor == *anchor)
            .map(|(id, instance)| (instance.rank, *id))
            .collect();
        found.sort_by(|a, b| b.cmp(a));
        found.into_iter().map(|(_, id)| id).collect()
    }
}
