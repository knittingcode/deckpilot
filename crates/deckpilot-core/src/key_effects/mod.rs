//! Key effects: temporary overlays (a pulsing or flashing border) that
//! actions, workflows and plugins put on a key without changing its stored
//! configuration (`docs/key-effects.md`).
//!
//! This module is the pure model, shared by the agent (devices) and the
//! app (previews):
//!
//! - [`spec`]: what an effect looks like, with bounded parameters;
//! - [`timing`]: what it shows at a moment, as a function of the time
//!   since it started;
//! - [`profile`]: named sets of effects for the states of a run
//!   (running, succeeded, failed, cancelled), built-in or the user's;
//! - [`registry`]: which effect shows on which key, by owner, layer and
//!   order, within limits, with the time injected.
//! - [`keys`]: the key that started a run, and keys named by text;
//! - [`lookup`]: the profile an action names.
//!
//! Drawing (`deckpilot_render::effects`) and the device's animation thread
//! (the agent) are elsewhere. Effects are never stored.

pub mod profile;
pub mod registry;
pub mod spec;
pub mod timing;

pub mod keys;
pub mod lookup;

#[cfg(test)]
mod registry_tests;

pub use keys::{anchor_of, parse_key, trigger_anchor};
pub use lookup::{
    EffectProfiles, ProfileLookupError, find_profile, find_profile_in, profile_id_problem,
};
pub use profile::{
    EffectProfile, EffectProfileEntry, EffectProfileId, EffectState, ProfileError, TERMINAL_STATUS,
    builtin, builtin_profiles,
};
pub use registry::{
    Changed, ClearScope, EffectInstanceId, EffectLayer, EffectLimits, EffectOwner, EffectRefusal,
    EffectRegistry, EffectRequest, EffectTarget, KeyAnchor, KeyEffects, KeyRef, Lifetime,
    MAX_KEY_REF, Rank, ScheduledEffect, drawn, top,
};
pub use spec::{
    CANCELLED_GREY, Easing, EffectError, EffectSpec, FAILURE_RED, FlashRestore, RUNNING_YELLOW,
    Rgb, SUCCESS_GREEN,
};
pub use timing::{ALPHA_LEVELS, Overlay, Sample, duration_ms, next_change_ms, sample, timeline};
