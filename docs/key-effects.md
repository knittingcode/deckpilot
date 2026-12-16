# Key effects

A key effect temporarily changes how a key looks (a pulsing or flashing
border) without changing its stored configuration. DeckPilot renders every
effect itself; callers only describe it. Effects are never stored: an agent
restart starts with none, and every key shows its own image.

This page describes the engine (model, timing, ownership, device
rendering), effect profiles, the app's previews and device mirror, the
actions that set and clear effects, and Run in terminal's automatic
feedback; the plugin API is in [Plugins](#plugins) below.

## Effects

| Kind | Parameters (lengths in units of a 72 px key) | Ends |
| --- | --- | --- |
| Pulse | colour, min/max opacity (0–100 %, max ≥ 10, min ≤ max), cycle 400–10 000 ms, thickness 1–12, radius 0–24, easing Sine (default) or Triangle, optional timeout 1 s–24 h | at its timeout, or when stopped |
| Flash | colour, count 1–10, on and off 50–2 000 ms each (all flashes ≤ 20 s), thickness 1–36 (36 fills the key), radius 0–24, then Restore or Hold 500–60 000 ms | after the flashes (and hold) |
| Solid | colour, thickness 1–12, radius 0–24, optional duration 200 ms–24 h | at its duration, or when stopped |

Defaults come from the owner's earlier Synapse app (concepts and constants
only, no code): pulse 18–100 % over 1.4 s, thickness 4, radius 8; flash
5 × 120/120 ms, thickness 6. Colours are written `#rrggbb`. A request
outside the bounds is refused (`effect-invalid`), never clamped.

Timing is a pure function of the time since the effect started
(`deckpilot_core::key_effects::timing`): the device and the app's preview
call the same functions.

- **Pulse**: phase `p = (t mod cycle) / cycle`; Sine `w = (1 − cos 2πp) / 2`,
  Triangle `w = 1 − |2p − 1|`; opacity `min + (max − min)·w`, starting at
  the minimum. Opacity is quantized to 32 levels, so a frame is sent only
  when the level changes.
- **Flash**: visible during the first `on` ms of each `on + off` period;
  changes only at its edges, so 5 flashes are 10 writes.
- **Solid**: one frame; no timer at all unless it has a duration.

The compositor (`deckpilot_render::effects::compose`) draws a band inside
the key's edge with rounded outer corners, anti-aliased over one pixel, and
blends `base·(1 − a·c) + colour·a·c` over the key's cached still image (or
its scrolling title). Pixels outside the band are the base's, byte for
byte.

## Who shows what

Every effect has an owner (a workflow run, a terminal session's automatic
feedback, or a plugin) and a unique instance id (`fx-<n>`). The rules
(`deckpilot_core::key_effects::registry`):

1. **Anchor**: an effect belongs to the key `(device, layout, page,
   control)` it was set on, resolved when it is set. It is drawn only
   while that device shows that layout and page; on another page, while
   locked or while an overlay (Calls) covers the device it is hidden and
   its clock runs on. A page switch never moves it to another key.
2. **Order**: on a key exactly one effect is drawn: the greatest
   `(layer, owner order, set order)` among the unfinished ones. Layers,
   lowest first: Status, Activity, Completion. The owner order is when the
   run, session or plugin invocation started. Effects never stack.
3. **Replacement**: a new effect of the same owner, key and layer replaces
   the old one.
4. **Completion**: an effect on the Completion layer also stops the same
   owner's Activity effect on that key, never another owner's. A completion
   effect must end by itself.
5. **Concurrency**: an older run's completion flash may briefly show over a
   newer run's running pulse (Completion beats Activity); when it is over
   the pulse resumes by itself. An older run's result never hides a newer
   run's result. A newer run never stops an older run's effect.
6. **Clear**: owners clear their own effects (one instance, or all of the
   owner's). Clearing every run of a workflow, or every effect of a key, is
   for the user's own workflows only, never for plugins or system feedback.
7. **Owner end**: when a run, session or plugin invocation ends, its scoped
   effects stop, except Completion effects, which run out their own time.
   Persistent effects (with a required timeout of at most 24 h) end when
   cleared or at their timeout. A plugin that stops, crashes, is disabled
   or uninstalled loses all of its effects.

### Limits

| Bound | Value |
| --- | --- |
| Effects per key (hidden ones included) | 4; over it the lowest is evicted if the new one outranks it, otherwise refused; plugins are refused, never evict |
| Per run or session / per plugin / per device / in all | 16 / 8 / 32 / 256 |
| Plugin set and clear rate | 5 a second, bursts of 10, per plugin |
| Pulse frame interval | ≥ 100 ms (≤ 10 frames a second) |
| Device writes from pulses and scrolling titles | ≤ 60 key writes a second: pulse intervals stretch evenly; scrolling titles keep their own rate (≤ 15 a second each) |
| Composed frames cached | 64 per device (least recently used out) |
| Threads | the device's existing animation thread; it sleeps while nothing changes |

Refusals have stable codes: `effect-invalid`, `effect-limit`,
`effect-rate`, `effect-target-not-permitted`, `no-trigger-key`,
`effect-owner-ended`. Effect requests carry only the effect, its colours
and ids; logs never include parameter values.

## Profiles in actions

Actions name an effect profile ("Effect profiles", below) by its id, as
plain text: `terminal.run`'s `keyFeedback` and Set Key Effect's `profile`
(`builtin:terminal-status` when empty). A terminal status maps to a state
with `EffectState::of_terminal`; running is drawn on the Activity layer,
the others on the Completion layer (they end by themselves, and replace
the same owner's running effect).

Both actions resolve the id in one place,
`deckpilot_core::key_effects::lookup`: built-in ids without storage, the
user's own from the agent's copy of its store (`SqliteStore::effect_profiles`,
loaded with the configuration and again after every save or delete). Each
action looks its profile up when it runs, once: Run in terminal at launch
(an edit made while its program runs changes nothing for that session),
Set Key Effect at each step, so an edit also reaches the later Set Key
Effect steps of a run already in progress or resumed. When
the action is saved, a user profile's id passes (the editor offers the
existing ones); text that is not an id, or a built-in id that names none,
is refused. A profile that does not exist when the action runs (deleted,
or from a newer DeckPilot): Run in terminal shows nothing and runs as
always; Set Key Effect fails (`effect-profile-unknown`).

## Set Key Effect and Clear Key Effect

The core module **Key Effects** (`modules/key-effects`) has two actions,
for workflow nodes, keys, gestures and Multi Action steps. Their forms are
generated from their parameters, in the action editor and in the workflow
builder.

Built-in modules reach the effects through the **module capability
`key-effects`** (*Show temporary effects on keys*), which the Key Effects
and Terminal modules declare and `ExecutionContext::key_effects` checks.
It is not the **plugin permission `keyEffects`** of plugin API 1.15
([Plugins](#plugins)), which a plugin's manifest declares with a scope
and the user grants; plugins never receive the module capability, and
built-in modules never need the permission. Neither is the IPC
capability `keyEffects` (protocol 28) an app uses to know the agent has
effect profiles.

**Set Key Effect** (`key-effects.set`):

| Parameter | Meaning |
| --- | --- |
| Key (`target`) | `trigger` (default): the key that started the run. `layoutKey` + Key number (`keyIndex`): another key of that page. `key` + Key id (`key`): a key by its id, such as another run's `{{ workflow.trigger.key.id }}` |
| State (`state`) | running (default), succeeded, failed, cancelled: which of the profile's effects |
| Profile (`profile`) | a profile id; `builtin:terminal-status` when empty |
| Colour (`color`) | `#rrggbb` instead of the effect's colour |
| Duration (`durationMs`) | a pulse or steady border ends after this long (200 ms–24 h); refused for a flash |
| Effect (`effect`) | advanced: an effect written out as JSON (`{"type":"flash","color":"#22c55e","count":3,…}`) instead of the profile's; the state then only chooses its layer |
| Layer (`layer`) | `status`, `activity` or `completion`; from the state when empty |
| Lifetime (`lifetime`) | `run` (default) or `persistent` with Timeout (`timeoutMs`, 1 s–24 h, required) |

Its output `instance` (`fx-<n>`) names the effect for a later Clear.

**Clear Key Effect** (`key-effects.clear`): Key as above, plus `any`
(every key); Instance (`instance`, from `{{ steps.<step>.output.instance }}`);
Whose effects (`scope`): `run` (default: this run's), `workflow` (every
run of this workflow) or `all` (everyone's on the key, the automatic
feedback included). With an Instance and no Key it is found on whatever
key it is. Its output `cleared` is how many ended.

Rules:

- **No invented target.** In a run no key started (a schedule, an event,
  the app's Run) `trigger` and `layoutKey` fail with `no-trigger-key`; no
  other key is picked. A key id is the one format of
  [variables §2.10](variables.md#210-trigger-context) (`dk1:…`, the text of
  `workflow.trigger.key.id`), read only in that exact spelling; the agent
  has no other key text. A key id that is not one is refused (when the
  action is saved, unless it comes from a variable; then when it runs).
- **Execution-scoped by default.** The effects a workflow run sets belong
  to it (`EffectOwner::Execution`): the agent starts the owner when the run
  starts or continues and ends it when the run is over (finished, failed,
  cancelled, expired, or a pause that could not be kept), so its running
  effects stop then; results run out their own time; persistent effects
  stay until cleared or timed out. A paused run keeps its effects while it
  waits; after an agent restart there are none.
- **Outside a run** (a key's own action, a Multi Action step) the press is
  the owner and it is over when the action returns: only what ends by
  itself or is persistent makes sense, and a running effect is refused
  (`effect-needs-run`) instead of vanishing at once. Each press is an owner of
  its own that ends at once, so a persistent effect set this way ends only
  at its timeout or by a Clear Key Effect with *Whose effects* `all` (a
  later press is another owner and cannot clear it as "this run's").
- **Privacy.** A value of a sensitive variable in any parameter is refused
  (`effect-sensitive-value`), and nothing of it is said. Results carry the
  instance id or a count; logs carry ids and codes, never values.
- Refusals keep the engine's codes (`effect-invalid`, `effect-limit`, …),
  plus `key-effects-unavailable` outside the agent. In a test run from the
  editor the actions are skipped like others that act (their effect is
  *opens*).

### The example workflow

Key → **Set Key Effect** (running) → **Run in terminal** (Completion
`wait`) → on `out`: **Set Key Effect** (succeeded); on `error`: a
**Condition** `{{ steps.run.output.status }}` equals `cancelled` → true:
**Set Key Effect** (cancelled), false: **Set Key Effect** (failed). Only
existing nodes: Run in terminal's outputs reach the nodes after it on the
error path too, so the condition reads the real result (`exitCode`
likewise). The running pulse and the result belong to the run, so the
result replaces the pulse, and the key is its own again once the flash is
over (`apps/agent/tests/key_effect_actions.rs`).

## Automatic feedback: Run in terminal

Run in terminal's `keyFeedback` (*Key appearance during execution* in the
action editor; `docs/terminal.md`) shows the session's state on the key
that started it without any workflow node:

- Off unless the user turns it on: existing actions are never changed, and
  a new action is off until *Show the status on the key that started it*
  is ticked; then `builtin:terminal-status` is written.
- The agent's launcher sets the running effect as the session starts, then
  follows the supervised session on its own thread and sets the effect of
  how it ended. A program that never starts flashes the failure at once.
- The effects belong to the session (`EffectOwner::Session`), ranked from
  its start: two sessions of one key each have their own pulse and result
  (an older one's flash shows over a newer one's pulse, which then goes
  on), and a result replaces only its own session's pulse. Effects of
  other owners on the key (a workflow's, a plugin's) are never cleared.
- It applies to a key's own action and to a workflow action whose run a
  key started; anything else has no key to show it on, and shows nothing.
- The thread that follows a session waits on the session's end in steps
  of 2 s and holds the agent's sessions only during a step; it never
  blocks the agent and is not joined. When the agent stops, its sessions
  end (stopped) and the keys may briefly show grey or, for a session that
  was already gone, red; effects are cleared at shutdown anyway. A program
  that ignores being stopped keeps its thread until the agent process
  exits.

## On devices

The agent (`apps/agent/src/animation.rs`, `effects.rs`):

- On every redraw of a device, the keys of the shown page that have a
  visible effect, or a scrolling title, are handed to the device's
  animation thread with their base: the cached still frame or the
  scrolling title. The service does not send their still images.
- The animation thread renders a key only when what it shows changes (the
  title's offset, the effect's quantized overlay) and sends only frames that
  differ from the last one sent. It sleeps until the next change and
  blocks without a timeout when nothing changes: a finished effect or a
  steady border costs nothing.
- A thread that wakes late (a loaded machine) never skips a flash phase:
  the effects of that key fall behind by the delay, at most 2 s, so each
  on and off phase is still drawn for its full length and five flashes
  look like five. The same holds when the thread gets a new effect after
  it started: the key's effects start that much later (at most 2 s), from
  the effect's first phase. The same applies to an effect it gets first
  after a page switch (before its end plus 2 s) or a device reconnect: it
  plays from its first phase, up to 2 s late, and its end on the device
  may come up to 2 s after watchers are told. An effect it drew before
  (its page shown again) keeps its place. Pulses and scrolling titles just catch up. The delay
  belongs to the key's effects: a pulse running under a completion flash
  keeps that flash's delay (up to 2 s) when the flash is over, until the
  key's effects change (a new effect, a clear, its owner ending), which
  starts them again with only the new effect's own delay, if any.
- Watchers (`watchKeyEffects`) are told an effect ended at its end on the
  effects' clock; the device may still draw its remaining phases for up
  to that delay.
- When an effect ends, the key's base frame is sent once; when an effect is
  cleared, the key leaves the animation and gets its still image.
- Setting or clearing an effect redraws only that device. Each new list is
  a new epoch: frames of an older list still on their way (a page, layout
  or profile switch, locking) are dropped by the device thread.
- Disconnecting stops the device's animation thread; the effects stay,
  their clocks running, and show again on reconnecting if they still last.
  Shutting down clears them.

### Cost

Measured by `the_cost_of_an_effect_is_bounded`
(`crates/deckpilot-render/src/effects.rs`; run with
`cargo test --release -p deckpilot-render cost -- --nocapture`): the
default pulse over a key with an icon, composed and encoded as JPEG at
quality 90 as the HID driver sends it, on an Apple Silicon Mac:

| Key | Interval | Frames per 1.4 s cycle | Compose + JPEG per frame | Data per key | 15 keys: CPU / data |
| --- | --- | --- | --- | --- | --- |
| 72 px (MK.2) | 50 ms | 25 (quantization limits it) | 0.12 ms | 50 KB/s | 3.3 % of a core / 742 KB/s |
| 72 px (MK.2) | 66 ms | 21 | 0.10 ms | 41 KB/s | 2.2 % / 620 KB/s |
| 72 px (MK.2) | **100 ms** | 14 | 0.10 ms | 28 KB/s | 1.5 % / 414 KB/s |
| 72 px (MK.2) | 150 ms | 10 | 0.10 ms | 20 KB/s | 1.0 % / 293 KB/s |
| 96 px (XL) | 100 ms | 14 | 0.13 ms | 37 KB/s | 1.9 % / 554 KB/s |
| 120 px (+) | 100 ms | 14 | 0.17 ms | 49 KB/s | 2.6 % / 738 KB/s |

Five flashes are 10 writes (about 26 KB at 72 px). CPU is small at every
rate; data is what grows. The default is therefore 100 ms (10 frames a
second) per pulsing key, with the device budget of 60 writes a second
stretching it when many keys pulse (15 pulsing MK.2 keys: 250 ms each,
about 120 KB/s in all), which keeps a full page of effects well within
what a full page of scrolling titles already sends.

**Not measured on hardware.** Whether 10 frames a second looks smooth on a
physical MK.2, how visible 120 ms flashes are, how JPEG compression treats
thin coloured borders, colour accuracy, and input latency with many
animated keys all need a physical Stream Deck MK.2; none of this was
validated on one.

## Effect profiles

A profile names the effect a key shows for each state of something that
runs: **running**, **succeeded**, **failed** and **cancelled**
(`deckpilot_core::key_effects::profile`). A state without an effect shows
the key's own look. Running is drawn on the Activity layer and may last
until it is stopped; the other three are drawn on the Completion layer and
must end by themselves (a flash, or a pulse or border with its end). A
terminal session that ended by a signal DeckPilot did not send, never
started, or ended unseen shows *failed* (`EffectState::of_terminal`).

| Id | Name | Running | Succeeded | Failed | Cancelled |
| --- | --- | --- | --- | --- | --- |
| `builtin:terminal-status` | Terminal status | pulse `#facc15`, 18–100 %, 1.4 s, thickness 4 | 5 flashes `#22c55e`, 120/120 ms, thickness 6 | 5 flashes `#dc2626` | 2 flashes `#9ca3af` |

- **Ids.** Built-in profiles are `builtin:<name>` and are never stored or
  exported; they cannot be changed or deleted, only duplicated. A user's
  profile has a lowercase UUID. A reference (e.g. `terminal.run`'s
  `keyFeedback`) is the id as text, at most 64 characters.
- **Resolving** an id: `deckpilot_core::key_effects::builtin(&id)` for
  built-in ids without storage; `SqliteStore::effect_profile(&id)` for both
  kinds, which is what the agent uses when a run starts. An id with no
  profile (deleted, or from a newer DeckPilot) resolves to `None`: no
  effect is shown and none is invented.
- **Bounds.** Every effect of a profile is checked with the engine's own
  bounds (`EffectSpec::validate`, see "Effects" above): colours, counts,
  durations, thickness and radius are refused out of range, never clamped.
  A name is 1–60 characters (trimmed, no control characters) and unique
  among all profiles, ignoring case. A database keeps at most 100 profiles.
  A profile needs an effect for at least one state.
- **Storage** (schema 22, `key_effect_profiles`): one row per user
  profile with its revision. A save names the revision it was edited from;
  a save over a newer revision is refused (`revision`), so two windows never
  overwrite each other. Nothing caches profiles: an edit applies to the
  next run.
- **Deleting** is refused (`inUse`) while an action, a layout's key or a
  workflow of any DeckPilot profile names the id; the refusal and the list
  carry where (names only, at most 20 listed, the count is exact).
  The check reads saved actions, layouts and the workflows of the
  DeckPilot profiles. It does not read workflow revisions, unpublished
  drafts or paused runs: a run of such a revision or a paused run that
  names a profile deleted meanwhile shows no effect for it (a missing
  profile resolves to none), and the run itself goes on.
- **Exports** (payload 10) carry the user's profiles the exported
  configuration uses, or all of them in an export of everything; built-in
  ones never. An import validates each, adds those whose id no profile here
  has (`Name (2)` … for a taken name) and keeps a local profile with the
  same id as it is. An import whose new profiles would take the database
  past 100 is refused (`limit`) before anything is written, so no imported
  action names a profile that was not added; its summary names each added
  profile as it is stored. An export without user profiles keeps its
  version.

### IPC (protocol 28, capability `keyEffects`)

| Request | Answer | Notes |
| --- | --- | --- |
| `listEffectProfiles` | `effectProfiles{profiles}` | built-in first, then by name; each with `builtin`, `revision`, `useCount`, `uses` |
| `saveEffectProfile{profile, expectedRevision}` | `effectProfile{profile}` | no revision: create (a new id); otherwise the revision it was edited from |
| `deleteEffectProfile{id}` | `ok` | refused while used |
| `watchKeyEffects{device, layout, page}` | `keyEffects{effects}` | desktop clients only; then `keyEffects{device, layout, page, effects}` messages with the whole list after every change, an effect ending by itself included |

Refusals carry the reason `effectProfile.<code>` (`nameTaken`, `revision`,
`inUse`, `builtin`, `limit`, `unknown`, `nameEmpty`, `nameTooLong`,
`nameInvalid`, `noEffects`, `invalidEffect`); messages name a parameter and
its bounds, never a value. A watched entry is `{control, instance, layer,
spec, elapsedMs, endsMs?}`: the effect drawn on that key now, with its
clock; nothing of a run's inputs or outputs. An effect that ends by itself
(a completion flash, a persistent effect's timeout) is a change too: when
it is over, the list is sent again, with the effect now drawn under it, if
any, or empty. The agent logs only the
operation, the revision and the refusal code. A client of protocol 27 has
none of this (see [compatibility.md](compatibility.md)).

## Previews and the device mirror

The app draws previews itself with the device's code
(`deckpilot_render::effect_preview`), through the Tauri command
`preview_key_effect(spec, keyPixels, overlay)`:

- the frames come from `timeline` with the device's pulse interval
  (100 ms, `PREVIEW_FRAME_INTERVAL_MS`, the agent's `EFFECT_INTERVAL_MS`)
  and the drawing from `compose`: over a sample key for Settings › Key
  effects (`effect_frames`), or only the border for the editor
  (`overlay_rgba`, the band's coverage recovered from `compose` over black
  and white, so the browser's blending over the key's image gives what the
  device composes, within rounding);
- a pulse plays one cycle in a loop until it ends; flashes play once (the
  settings page plays them again after a short pause); at most 90 s are
  drawn;
- with reduced motion, a still frame (a pulse at its brightest, a flash
  lit) stands for the effect while it lasts.

The Layout Designer watches the page it shows on the selected, connected
device (`watchKeyEffects`) and lays each key's effect over that key,
playing from the effect's `elapsedMs`, so the editor shows what the
device's keys show. The settings page bounds every field with the engine's
limits (`key_effect_limits`) and says what is out of range.

## Plugins

Plugins describe effects through plugin API 1.15: the `keyEffects`
permission with a `scope` (`trigger`, `layout` or `devices`) and the
operations `keyEffect.set` and `keyEffect.clear`
([SDK: key effects](marketplace/sdk/key-effects.md)). A plugin's effects
are owned by the plugin in its workflow run (`Plugin { plugin, execution }`);
outside a run each invocation has an owner id of its own, begun when the
invocation starts running:

- the agent resolves `trigger` and `layoutKey` from the run's own trigger
  key and checks every key against the scope again;
- the agent fills in a one-hour end for a pulse or a steady border that has
  none;
- the plugin's limits and rate (the table above) apply, and a plugin is
  refused on a full key rather than evicting;
- the effects end when the run ends (outside a run, when the invocation
  ends, however it ends), and all of them, persistent ones included, when
  the plugin's host is gone after an invocation (the supervisor's own
  rule: a crash, a trap, a timeout, a host stopped to cancel it) or the
  plugin stops, is disabled, updated or uninstalled; an
  ended plugin owner sets no effect at all afterwards
  (`apps/agent/src/plugins/executor/key_effects.rs`).

A plugin never reaches a device and never sends pixels.
