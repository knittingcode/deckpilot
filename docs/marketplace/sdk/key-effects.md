# Key effects (plugin API 1.15)

A plugin can show how something is going on a Stream Deck key with a
temporary effect: a pulsing border while a command runs, quick green
flashes when it succeeded, red ones when it failed. The plugin **describes**
the effect. DeckPilot draws it on the device and in the app's preview, with
the same timing, and restores the key's own look when the effect ends. The
plugin never sends pixels, never reaches a USB device and never changes the
key's stored configuration. The engine itself, its timing and its
ownership rules are in [Key effects](../../key-effects.md).

## Declaring it

```json
"engines": { "pluginApi": "^1.15" },
"permissions": [
  { "kind": "keyEffects", "scope": "trigger",
    "justification": "Shows on the key you pressed whether the build is running, passed or failed." }
]
```

The manifest must declare `^1.15` (the validator refuses `keyEffects`
below it), and the plugin says the same with
`Plugin::requires_api(KEY_EFFECTS_API_LEVEL)`. An agent that provides less
reports the plugin `incompatible` and does not offer it for install, so a
plugin with this permission is never half-working on an older DeckPilot.

`scope` says which keys the effects may reach. It sets the consent tier,
and a wider scope in an update asks for consent again:

| `scope` | Keys | Tier |
| --- | --- | --- |
| `trigger` | Only the key that started the run (a key press, or a workflow a key started) | low |
| `layout` | Also the other keys of that device and layout, by index or key id | medium |
| `devices` | Any key of any device, by a key id a workflow handed the plugin | high |

Ask for the narrowest one that works. Most plugins need `trigger` only.

## Setting and clearing

```rust
use deckpilot_plugin_sdk::prelude::*;
use deckpilot_plugin_sdk::{KeyEffect, KeyEffectRequest, EffectLayer, EffectTarget};

// A yellow pulse on the key that started the run, until the run ends.
let running = ctx.set_key_effect(KeyEffect::pulse("#facc15"))?;

// Five green flashes; a completion also ends this run's pulse on the key.
ctx.set_key_effect(KeyEffect::flash("#22c55e").count(5))?;

// A steady border on key 3 of the same layout (needs `layout`), kept for a
// minute after the run ends unless cleared.
ctx.set_key_effect(
    KeyEffectRequest::new(KeyEffect::solid("#9ca3af"))
        .layout_key(3)
        .layer(EffectLayer::Status)
        .persistent(60_000),
)?;

ctx.clear_key_effect(&running)?;                          // one effect, by its id
ctx.clear_key_effects(Some(EffectTarget::Trigger))?;      // this run's, on the trigger
ctx.clear_key_effects(None)?;                             // this run's, everywhere
```

| Operation | `Context` | Answer |
| --- | --- | --- |
| `keyEffect.set {target?, effect, layer?, persistentTimeoutMs?}` | `set_key_effect` | `{instance: "fx-<n>"}` |
| `keyEffect.clear {instance?, target?}` | `clear_key_effect`, `clear_key_effects` | `{cleared: n}` |

- **`target`**: `"trigger"` (the default), `{"layoutKey": n}` or
  `{"key": "<id>"}`. A key id is the opaque `workflow.trigger.key.id` of a
  run ([variables](../../variables.md), §2.10), passed to the plugin as a
  parameter; pass it on unchanged. It is read only in that exact spelling
  (at most 256 bytes); any other text, including another spelling of the
  same key, is refused with `effect-invalid`. There is no second key
  format. Plugins never see or need hardware ids. A run that no key
  started has no trigger key: `"trigger"` and `layoutKey` are refused with
  `no-trigger-key`.
- **`effect`**: DeckPilot's own definition, built with `KeyEffect::pulse`,
  `flash` or `solid` (DeckPilot's defaults) or read from JSON with
  `KeyEffect::from_json`. Every bound is DeckPilot's (see
  [Key effects](../../key-effects.md#effects)). A value outside them is
  refused, never clamped.
- **`layer`**: `status` < `activity` < `completion`. A completion flash
  shows over a running pulse, which shows over a lasting status. By
  default a flash is a completion and the others are an activity.
- **`persistentTimeoutMs`**: 1,000 to 3,600,000. The effect outlives its run
  until it is cleared or the time has passed.

A new effect of the same run on the same key and layer replaces the old
one. A completion ends the same run's activity on that key, and never
another run's or another plugin's.

## Lifetime and ownership

The owner of an effect is the plugin in its workflow run. Outside a
run (a key's direct action, the app), each invocation is an owner of its
own, so two quick presses never share one. The owner starts when the
invocation starts running, not when it is queued. The host ends the
plugin's effects in these cases:

- **When the run ends** (succeeded, failed or cancelled). Outside a run,
  when the invocation ends, however it ends. So a workflow can set
  *running* in one node and *succeeded* in a later one. Completion
  flashes run out by themselves; persistent effects keep their timeout.
- **When the plugin's host fails or the plugin stops**: a single crash,
  trap or timeout of an invocation, a disable, an update, an uninstall or
  quarantine. Every effect of the plugin ends, persistent ones included,
  and an ended owner sets no effect at all afterwards. A timeout counts as
  a crash: one invocation that runs past its time limit (its host is
  stopped) ends **all** of the plugin's effects, those of other runs too.
  So does a host stopped to cancel a run. Keep invocations short.
- **After one hour at most**, whatever else happens. A pulse without
  `timeoutMs` or a steady border without `durationMs` is given that end.
- **Never by another plugin.** `keyEffect.clear` only stops the plugin's
  own effects. An instance id of another plugin clears nothing.

Effects are never stored. An agent restart starts with none.

## Limits

These are shared with DeckPilot's own Set Key Effect
([Limits](../../key-effects.md#limits)):

| Bound | Value | Refusal |
| --- | --- | --- |
| Effects of one plugin at once | 8 | `effect-limit` |
| Effects on one key | 4 (a plugin's request on a full key is refused, never evicts) | `effect-limit` |
| Sets and clears | 5 a second, bursts of 10, per plugin | `effect-rate` (`Throttled`) |
| Longest effect | 1 hour | `effect-invalid` |

A refusal's message starts with its stable code (`effect-invalid`,
`effect-limit`, `effect-rate`, `effect-target-not-permitted`,
`no-trigger-key`, `effect-owner-ended`, `effects-unavailable`).
`key_effect_refusal(&error)` reads it. A key the scope does not reach is
`NotPermitted`. An agent without key effects answers `Unavailable`, and
one that predates plugin API 1.15 answers `Unsupported`.

Effect requests carry only the effect, its colours and ids. Logs name the
plugin, the operation and the outcome code, never the effect. Effects do
not work in a key's state call.

## Testing

`MockHost::allow_all()` answers `keyEffect.set` with `fx-1` and
`keyEffect.clear` with one cleared. Use `MockHost::new` to check the
requests your plugin sends or to answer with a refusal.
