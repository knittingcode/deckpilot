//! Plugin API 1.15, key effects: [`Context::set_key_effect`] and
//! [`Context::clear_key_effects`] (`docs/key-effects.md`, "Plugins").
//!
//! The plugin describes a temporary border on a key ([`KeyEffect`]);
//! DeckPilot draws it on the device and in the app's preview and restores
//! the key's own look when it ends. The plugin never sends pixels and never
//! changes the key's stored configuration. It needs the `keyEffects`
//! permission with a scope that reaches the key (`trigger`, `layout` or
//! `devices`) and a manifest of `^1.15`
//! ([`KEY_EFFECTS_API_LEVEL`](crate::KEY_EFFECTS_API_LEVEL)).
//!
//! An effect ends with the run that set it, unless it is persistent
//! ([`KeyEffectRequest::persistent`]); all of a plugin's effects end when
//! it stops, crashes, is disabled or uninstalled. A refusal starts its
//! message with a stable code ([`key_effect_codes`](crate::key_effect_codes),
//! [`refusal_code`]). An agent that does not carry the operations out
//! answers [`CapabilityErrorKind::Unsupported`].

use deckpilot_plugin_abi::CapabilityRequest;
use deckpilot_plugin_abi::key_effects::{
    Easing, Effect, EffectLayer, EffectTarget, FlashRestore, KeyEffectClear, KeyEffectClearReply,
    KeyEffectSet, KeyEffectSetReply,
};

use super::{CapabilityError, CapabilityErrorKind, Context, malformed};

/// A key effect, built from DeckPilot's defaults: a pulse
/// ([`KeyEffect::pulse`]), flashes ([`KeyEffect::flash`]) or a steady
/// border ([`KeyEffect::solid`]). Every value is checked by the agent
/// against DeckPilot's bounds; one outside them is refused, never clamped.
///
/// ```
/// use deckpilot_plugin_sdk::KeyEffect;
///
/// let running = KeyEffect::pulse("#facc15").cycle_ms(1400);
/// let done = KeyEffect::flash("#22c55e").count(5);
/// assert_eq!(done.count_of(), Some(5));
/// # let _ = running;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEffect(Effect);

impl KeyEffect {
    /// A border whose opacity rises and falls, from 18 % to 100 % every
    /// 1.4 s, 4 units thick, radius 8: until the run ends, or
    /// [`KeyEffect::timeout_ms`].
    pub fn pulse(color: &str) -> Self {
        Self(Effect::Pulse {
            color: color.to_owned(),
            min_opacity: 18,
            max_opacity: 100,
            cycle_ms: 1_400,
            thickness: 4,
            radius: 8,
            easing: Easing::Sine,
            timeout_ms: None,
        })
    }

    /// Five quick flashes (120 ms on, 120 ms off), 6 units thick, radius 8;
    /// then the key's own look.
    pub fn flash(color: &str) -> Self {
        Self(Effect::Flash {
            color: color.to_owned(),
            count: 5,
            on_ms: 120,
            off_ms: 120,
            thickness: 6,
            radius: 8,
            restore: FlashRestore::Restore,
        })
    }

    /// A steady border, 4 units thick, radius 8: until the run ends, or
    /// [`KeyEffect::duration_ms`].
    pub fn solid(color: &str) -> Self {
        Self(Effect::Solid {
            color: color.to_owned(),
            thickness: 4,
            radius: 8,
            duration_ms: None,
        })
    }

    /// The same effect in another colour (`#rrggbb`).
    #[must_use]
    pub fn color(mut self, value: &str) -> Self {
        match &mut self.0 {
            Effect::Pulse { color, .. }
            | Effect::Flash { color, .. }
            | Effect::Solid { color, .. } => {
                value.clone_into(color);
            }
        }
        self
    }

    /// Border thickness in key units of a 72 px key.
    #[must_use]
    pub fn thickness(mut self, value: u8) -> Self {
        match &mut self.0 {
            Effect::Pulse { thickness, .. }
            | Effect::Flash { thickness, .. }
            | Effect::Solid { thickness, .. } => *thickness = value,
        }
        self
    }

    /// Corner radius in key units of a 72 px key.
    #[must_use]
    pub fn radius(mut self, value: u8) -> Self {
        match &mut self.0 {
            Effect::Pulse { radius, .. }
            | Effect::Flash { radius, .. }
            | Effect::Solid { radius, .. } => {
                *radius = value;
            }
        }
        self
    }

    /// A pulse's cycle (ignored for other effects).
    #[must_use]
    pub fn cycle_ms(mut self, value: u32) -> Self {
        if let Effect::Pulse { cycle_ms, .. } = &mut self.0 {
            *cycle_ms = value;
        }
        self
    }

    /// A pulse's opacities in percent (ignored for other effects).
    #[must_use]
    pub fn opacity(mut self, min: u8, max: u8) -> Self {
        if let Effect::Pulse {
            min_opacity,
            max_opacity,
            ..
        } = &mut self.0
        {
            *min_opacity = min;
            *max_opacity = max;
        }
        self
    }

    /// A pulse moving linearly instead of the default sine.
    #[must_use]
    pub fn triangle(mut self) -> Self {
        if let Effect::Pulse { easing, .. } = &mut self.0 {
            *easing = Easing::Triangle;
        }
        self
    }

    /// A pulse that ends by itself after `ms`.
    #[must_use]
    pub fn timeout_ms(mut self, ms: u32) -> Self {
        if let Effect::Pulse { timeout_ms, .. } = &mut self.0 {
            *timeout_ms = Some(ms);
        }
        self
    }

    /// A steady border that ends by itself after `ms`.
    #[must_use]
    pub fn duration_ms(mut self, ms: u32) -> Self {
        if let Effect::Solid { duration_ms, .. } = &mut self.0 {
            *duration_ms = Some(ms);
        }
        self
    }

    /// How many flashes (ignored for other effects).
    #[must_use]
    pub fn count(mut self, value: u8) -> Self {
        if let Effect::Flash { count, .. } = &mut self.0 {
            *count = value;
        }
        self
    }

    /// A flash's on and off times.
    #[must_use]
    pub fn timing(mut self, on: u32, off: u32) -> Self {
        if let Effect::Flash { on_ms, off_ms, .. } = &mut self.0 {
            *on_ms = on;
            *off_ms = off;
        }
        self
    }

    /// After its flashes, the border stays solid for `ms`.
    #[must_use]
    pub fn hold_ms(mut self, ms: u32) -> Self {
        if let Effect::Flash { restore, .. } = &mut self.0 {
            *restore = FlashRestore::Hold { ms };
        }
        self
    }

    /// A flash's count; `None` for other effects.
    pub fn count_of(&self) -> Option<u8> {
        match &self.0 {
            Effect::Flash { count, .. } => Some(*count),
            _ => None,
        }
    }

    /// The effect as the ABI carries it.
    pub fn as_effect(&self) -> &Effect {
        &self.0
    }

    /// Reads an effect in DeckPilot's own JSON (`{"type":"pulse",…}`), as
    /// a parameter or a setting may hold it. The error never repeats the
    /// value: serde's own message quotes what it refuses, and a parameter
    /// or setting may hold a secret.
    pub fn from_json(value: serde_json::Value) -> Result<Self, String> {
        serde_json::from_value(value).map(Self).map_err(|_| {
            "not a key effect: a field is missing or not allowed, or a value has the wrong type"
                .to_owned()
        })
    }
}

impl From<KeyEffect> for Effect {
    fn from(effect: KeyEffect) -> Self {
        effect.0
    }
}

/// Where an effect goes, its layer and whether it outlives the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEffectRequest(KeyEffectSet);

impl KeyEffectRequest {
    /// `effect` on the key that started the run, on its default layer.
    pub fn new(effect: KeyEffect) -> Self {
        Self(KeyEffectSet {
            target: EffectTarget::Trigger,
            effect: effect.0,
            layer: None,
            persistent_timeout_ms: None,
        })
    }

    /// Another key of the trigger's device, layout and page (needs the
    /// `layout` scope).
    #[must_use]
    pub fn layout_key(mut self, index: u16) -> Self {
        self.0.target = EffectTarget::LayoutKey(index);
        self
    }

    /// A key by the id a workflow handed the plugin
    /// (`workflow.trigger.key.id` of a run): the `layout` scope reaches
    /// keys of the trigger's device and layout, `devices` any key.
    #[must_use]
    pub fn key(mut self, id: &str) -> Self {
        self.0.target = EffectTarget::Key(id.to_owned());
        self
    }

    /// The layer: a completion shows over an activity, which shows over a
    /// status. Default: flashes complete, the others are an activity.
    #[must_use]
    pub fn layer(mut self, layer: EffectLayer) -> Self {
        self.0.layer = Some(layer);
        self
    }

    /// The effect outlives its run, until cleared or `ms` passed (1 s to
    /// 1 h).
    #[must_use]
    pub fn persistent(mut self, ms: u32) -> Self {
        self.0.persistent_timeout_ms = Some(ms);
        self
    }

    /// The request as the ABI carries it.
    pub fn as_request(&self) -> &KeyEffectSet {
        &self.0
    }
}

impl From<KeyEffect> for KeyEffectRequest {
    fn from(effect: KeyEffect) -> Self {
        Self::new(effect)
    }
}

/// The stable code at the start of a refused key effect's message
/// (`effect-limit`, `no-trigger-key`…), if it has one.
pub fn refusal_code(error: &CapabilityError) -> Option<&str> {
    let code = error.detail().split(':').next()?;
    deckpilot_plugin_abi::key_effects::codes::ALL
        .iter()
        .copied()
        .find(|known| *known == code)
}

fn bad_request(op: &'static str, problem: &impl std::fmt::Display) -> CapabilityError {
    CapabilityError {
        op,
        kind: CapabilityErrorKind::BadRequest,
        detail: format!("the request's {problem}"),
        target: None,
        network: None,
    }
}

impl Context<'_> {
    /// Starts an effect (op `keyEffect.set`, plugin API 1.15) and answers
    /// its id (`fx-<n>`), for [`Context::clear_key_effect`]. A new effect
    /// of the plugin's run on the same key and layer replaces the old one;
    /// a completion also ends the run's activity there.
    ///
    /// ```
    /// use deckpilot_plugin_sdk::testing::MockHost;
    /// use deckpilot_plugin_sdk::KeyEffect;
    ///
    /// let mut host = MockHost::allow_all();
    /// let mut ctx = host.context();
    /// let running = ctx.set_key_effect(KeyEffect::pulse("#facc15")).unwrap();
    /// assert!(running.starts_with("fx-"));
    /// ```
    pub fn set_key_effect(
        &mut self,
        request: impl Into<KeyEffectRequest>,
    ) -> Result<String, CapabilityError> {
        let request = CapabilityRequest::KeyEffectSet(request.into().0);
        if let Err(problem) = request.validate() {
            return Err(bad_request("keyEffect.set", &problem));
        }
        let value = self.call("keyEffect.set", &request)?;
        serde_json::from_value::<KeyEffectSetReply>(value)
            .map(|reply| reply.instance)
            .map_err(|_| malformed("keyEffect.set", "an effect id"))
    }

    /// Stops one of the plugin's effects by its id (op `keyEffect.clear`);
    /// answers whether it was still there.
    pub fn clear_key_effect(&mut self, instance: &str) -> Result<bool, CapabilityError> {
        self.clear(KeyEffectClear {
            instance: Some(instance.to_owned()),
            target: None,
        })
        .map(|cleared| cleared > 0)
    }

    /// Stops the plugin's effects of this run: on the key that started it
    /// with `Some(EffectTarget::Trigger)`, everywhere with `None`. Answers
    /// how many stopped. Never another plugin's or DeckPilot's own.
    pub fn clear_key_effects(
        &mut self,
        target: Option<EffectTarget>,
    ) -> Result<u32, CapabilityError> {
        self.clear(KeyEffectClear {
            instance: None,
            target,
        })
    }

    fn clear(&mut self, args: KeyEffectClear) -> Result<u32, CapabilityError> {
        let request = CapabilityRequest::KeyEffectClear(args);
        if let Err(problem) = request.validate() {
            return Err(bad_request("keyEffect.clear", &problem));
        }
        let value = self.call("keyEffect.clear", &request)?;
        serde_json::from_value::<KeyEffectClearReply>(value)
            .map(|reply| reply.cleared)
            .map_err(|_| malformed("keyEffect.clear", "a count"))
    }
}

#[cfg(test)]
mod tests {
    use deckpilot_plugin_abi::key_effects::{EffectLayer, EffectTarget};
    use deckpilot_plugin_abi::{CallErrorCode, CallResult, CapabilityRequest};
    use serde_json::json;

    use super::{KeyEffect, KeyEffectRequest, refusal_code};
    use crate::CapabilityErrorKind;
    use crate::testing::MockHost;

    #[test]
    fn the_builders_write_deckpilots_json() {
        let pulse = serde_json::to_value(KeyEffect::pulse("#facc15").as_effect()).unwrap();
        assert_eq!(
            pulse,
            json!({"type": "pulse", "color": "#facc15", "minOpacity": 18, "maxOpacity": 100,
                   "cycleMs": 1400, "thickness": 4, "radius": 8, "easing": "sine"})
        );
        let flash = KeyEffect::flash("#dc2626").count(2).hold_ms(800);
        assert_eq!(
            serde_json::to_value(flash.as_effect()).unwrap(),
            json!({"type": "flash", "color": "#dc2626", "count": 2, "onMs": 120,
                   "offMs": 120, "thickness": 6, "radius": 8,
                   "restore": {"mode": "hold", "ms": 800}})
        );
        let read = KeyEffect::from_json(json!({"type": "solid", "color": "#9ca3af",
                                               "thickness": 2, "radius": 0}))
        .unwrap();
        assert_eq!(read, KeyEffect::solid("#9ca3af").thickness(2).radius(0));
        assert!(KeyEffect::from_json(json!({"type": "image"})).is_err());
        // The error never repeats the value (#660).
        for bad in [
            json!({"type": "SYNTH-SECRET-TYPE-1"}),
            json!({"type": "solid", "color": "SYNTH-SECRET-COLOR-2"}),
            json!({"type": "solid", "color": "#9ca3af", "SYNTH-SECRET-FIELD-3": 1}),
            json!("SYNTH-SECRET-STRING-4"),
        ] {
            let e = KeyEffect::from_json(bad).unwrap_err();
            assert!(!e.contains("SYNTH-SECRET"), "{e}");
            assert!(e.starts_with("not a key effect"), "{e}");
        }
    }

    #[test]
    fn requests_reach_the_host_as_built() {
        let mut host = MockHost::new(|req| match req {
            CapabilityRequest::KeyEffectSet(set) => {
                assert_eq!(set.target, EffectTarget::LayoutKey(3));
                assert_eq!(set.layer, Some(EffectLayer::Status));
                assert_eq!(set.persistent_timeout_ms, Some(60_000));
                CallResult::Ok(json!({"instance": "fx-7"}))
            }
            CapabilityRequest::KeyEffectClear(clear) => {
                assert_eq!(clear.instance.as_deref(), Some("fx-7"));
                CallResult::Ok(json!({"cleared": 1}))
            }
            _ => CallResult::Ok(serde_json::Value::Null),
        });
        let mut ctx = host.context();
        let request = KeyEffectRequest::new(KeyEffect::solid("#22c55e"))
            .layout_key(3)
            .layer(EffectLayer::Status)
            .persistent(60_000);
        assert_eq!(ctx.set_key_effect(request).unwrap(), "fx-7");
        assert!(ctx.clear_key_effect("fx-7").unwrap());
    }

    #[test]
    fn a_bad_request_never_leaves_the_plugin() {
        let mut host = MockHost::new(|_| panic!("nothing is sent"));
        let mut ctx = host.context();
        let error = ctx.set_key_effect(KeyEffect::pulse("yellow")).unwrap_err();
        assert_eq!(error.kind(), CapabilityErrorKind::BadRequest);
        let error = ctx
            .set_key_effect(KeyEffectRequest::new(KeyEffect::flash("#ffffff")).persistent(10))
            .unwrap_err();
        assert_eq!(error.kind(), CapabilityErrorKind::BadRequest);
        assert!(ctx.clear_key_effect("12").is_err());
    }

    #[test]
    fn a_refusal_keeps_its_code() {
        let mut host = MockHost::new(|req| match req {
            CapabilityRequest::KeyEffectSet(_) => CallResult::error(
                CallErrorCode::Throttled,
                "effect-rate: key effects are requested too often",
            ),
            _ => CallResult::error(CallErrorCode::UnsupportedOp, "unknown op"),
        });
        let mut ctx = host.context();
        let error = ctx.set_key_effect(KeyEffect::flash("#22c55e")).unwrap_err();
        assert_eq!(error.kind(), CapabilityErrorKind::Throttled);
        assert_eq!(refusal_code(&error), Some("effect-rate"));
        // An agent that predates plugin API 1.15.
        let error = ctx.clear_key_effects(None).unwrap_err();
        assert_eq!(error.kind(), CapabilityErrorKind::Unsupported);
        assert_eq!(refusal_code(&error), None);
    }
}
