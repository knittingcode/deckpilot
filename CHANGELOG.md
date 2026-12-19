# Changelog

All notable changes to DeckPilot. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). The section of a version is used
as the notes of its GitHub release and of the in-app update.

**Release status.** The first stable release is 0.6.0 (2026-11-17). The
public pre-releases before it were 0.6.0-alpha.3 and 0.6.0-alpha.4
(0.6.0-alpha.1 and 0.6.0-alpha.2 were not published). 0.5.0 existed only
as two signed draft prereleases (0.5.0-1 and 0.5.0-2) made to test signing,
notarization and packaging, since deleted; they were never made public and
are not offered by the updater. The versions before 0.5.0 were never
released either. 0.6.0 is the first version intended for publication.

## [Unreleased]

## [0.22.2] - 2026-12-19

**Before you upgrade.** 0.22.2 is a patch release of 0.22.1. There is no
database migration (schema 22 stays), and the plugin store (schema 7),
export payloads (10) and the workflow file format (1) are unchanged.
Upgrading from 0.22.0 or 0.22.1 needs no backup and no step of its own;
upgrading from an older version is the upgrade of 0.22.0
(`docs/compatibility.md`).

- The app and the agent still speak IPC protocol 28.
- Plugin API unchanged (1.15). The eleven bundled plugins are their
  security rebuilds (see Security): same actions, settings and
  permissions, updated at the first start with grants and on or off state
  kept.
- Terminal sessions on Windows stay off, as in 0.22.1.

### Added

- `DECKPILOT_PERF_STATS=1` starts the agent with performance counters for
  hardware tests: once a second it logs one line of counts and timings of
  input reads, dispatch, actions, key effect frames and device writes
  (`docs/hardware-qa.md`). Off by default, and then without cost; the
  lines hold no serial number, name or path.

### Fixed

- A workflow run never shows more steps running at once than it runs.
  When several parallel branches ended together, the next ones could be
  reported started before all the ended ones were reported finished, so
  a run's progress briefly showed five steps running where at most four
  run at a time. A branch's place is now given to the next one only once
  its end was reported (#729).
- A key effect's flashes are all drawn on a busy machine. When the
  device's animation thread got a new effect late, the phases already
  over were skipped: a five-flash result showed three flashes when the
  effect reached the thread half a second late, one after a second. The
  effect now starts from its first phase, that much later (at most 2 s),
  as a late flash edge already did. The same applies to an effect first
  shown after a page switch or a device reconnect: it plays from its first
  phase, up to 2 s late, and may end on the device up to 2 s after the
  app's mirror is told it ended (#727).
- On macOS, a program run by a workflow step (**Run Command**,
  `system.run-command`, or a plugin's or Scripts' `process.run` /
  `shell.run`) that was stopped for a moment, by a debugger, `kill -STOP`
  or itself, was taken for ended: it was killed and the step failed. A
  stopped program is now waited for until it is continued and ends;
  cancelling or a timeout still ends it and everything it started (#713).
- Stopping a terminal session, or its program ending by itself, on macOS
  and Linux ends everything the program left running in its process
  group. A program started in the background that ignores the hang-up and
  no longer uses the terminal (`nohup sleep 600 >/dev/null 2>&1 </dev/null
  &`) kept running after the session showed *Cancelled* or *Succeeded*;
  it is now killed once the program has exited, before its process group
  could be reused by another program (#707).
- The app's device mirror (Layout Designer and Key Effects) now shows a
  key's pulse again once a completion flash over it is over. When a key
  was pressed again while its run's green flash still showed, the Stream
  Deck pulsed for the second run after the flash, but the mirror (and any
  other client watching the key's effects) was not told: it showed
  nothing running until the second run ended. Likewise, the mirror was
  never told that a lone flash was over. An effect that ends by itself is
  now reported like any other change (#703).
- A **Scripts** step of a workflow works on the run's project. A run keeps
  the project it started with (and its repositories' folders), but a
  Scripts step took the project active in the app when it ran: switching
  to another project while the run waited at a question, a delay or a wait
  made the script read (and, if granted, change) the other project's
  repositories while the run's other steps used the first. Run from a key
  outside a workflow, or from the app, a script still uses the active
  project, and it still needs its `projects.read` grant.
- The variable picker and the Variables page name the run's state
  (`workflow.state`) *Run state* and its workflow revision
  (`workflow.revision`) *Workflow revision*: both were listed as a second
  and a third *Run id*.
- **Polish interface:** the modules built into DeckPilot show in Polish:
  their names (Settings shows *Powiadomienia*, not *Notifications*), their
  descriptions, the Terminals and Work Session entries of the sidebar,
  the settings of the HTTP, Notifications, System and Terminal pages, and
  the names and descriptions of their actions in the Action Library, the
  workflow palette and wherever an action type is named. On the Variables
  page, *You* and *… module* are translated, and a plugin's variables
  name the plugin, not its id (*deckpilot.projects module*). In the workflow builder,
  screen readers hear connections named by their steps (not by internal
  ids), with React Flow's hints and controls in the app's language.
  Built-in actions are still found by their English names, and where a
  built-in action and a plugin's have the same name, the library, the
  palette and the type chooser say which is which (*· built-in*,
  *· Key Effects plugin*).
- Quotes typed into a program's arguments stay straight on macOS. With the
  system's *Use smart quotes and dashes* on, `echo "x"` typed into *Run in
  terminal* › Arguments was saved as `echo „x”` (or with “ ”), which the
  shell does not take for quotes. Fields whose text is passed on as typed
  (programs, arguments, commands, paths, URLs, templates and their parts,
  values compared or matched, keys, allow-lists, headers, code) no longer
  get smart quotes, dashes, automatic corrections or capitals. Prompts,
  messages and titles people read keep the system's spell checking.
- The Marketplace no longer stays at *Registry not verified yet* after a
  start without network. When the registry cannot be reached (no network
  yet, a server error or a timeout) while it has never been verified or
  is stale, DeckPilot tries again by itself after 5 s, 15 s, 1 min, 3 min
  and then every 5 minutes, until it is verified; before, only Retry did.
  The Marketplace says that the registry cannot be reached and when the
  next attempt is, and updates once it succeeds. Every attempt is the same
  verified refresh as before: nothing about what is trusted changed.
- After a save, the Device Editor and the workflow editor no longer say
  *Unsaved* (*Unsaved changes*), and *Run workflow* is no longer kept
  disabled with *Save first*. A key's gesture with overridden parameters,
  or a workflow node with values of its own, came back from the agent with
  its values in another order (and a node without empty ones), which the
  editors took for a change until the page was opened again. The same
  after adding a Set variable, Output, Sub-workflow or Wait for event node
  that has no values yet. What was saved was right.
- A *Run in terminal* workflow node whose Program is a shell, with
  Arguments written as they are in the node (*Value for this node*), runs
  again. Every value of a node was treated as if another step or a
  variable had filled it, so the run was refused, and the message pointed
  to *Shells that may receive values from variables*, which could not
  help. The terminal now tells a node's own values from the values its
  mappings fill, and judges the node's own as a key's override: Arguments
  written in the node with project, shared or system variables can use
  that setting once the shell is opted in, and a Program the node maps from
  a variable runs with Arguments written as they are (still only an
  allowed executable). A workflow variable's or another step's value never
  reaches a shell, and a Program named by a variable never receives values
  of variables. A refusal now says why, and names that setting only where
  it can make the run work. Nothing else changes: a plugin's `connection`
  parameter or `url.openParam` written in a workflow node is still refused,
  as before.
- **Device editor:** an action from the library can be assigned without
  dragging it. Enter on a library entry assigns it to the gesture whose
  *Add action* button opened the library, or else to the selected key or
  dial, as a drop there would; screen readers hear where it goes and that
  it was assigned. With nothing selected, Enter says to select a control
  first. Space still starts a keyboard drag.
- A URL in a message, a log line or execution history is now shown as
  its scheme, host and port only, with `/…` where a path, query or
  fragment was left out (`https://hooks.example.test/…`). The path was
  shown before, and a webhook (Slack, Discord, …) carries its token in
  the path. This applies to the HTTP Request and Health Check actions
  (their messages, progress and errors), to errors about a refused URL or
  redirect, including a plugin's requests, and to the Website action's
  message. A `mailto:` address shows only the domain of each recipient.
  The request still goes to the whole URL and the page that opens is the
  whole URL (#661).
- **Changed outputs.** The `url` output of the HTTP Request action (now
  *Final site*) and of the Website action (now *Site*) is the origin only,
  such as `https://hooks.example.test`, since it is kept in history and
  shown in a run. A workflow that maps it still validates and runs, but
  gets the origin. The Website action has a new `fullUrl` output with the
  address it opened. It is kept out of history like a response body, so
  it can fill another action's parameter but cannot be shown in a
  question or stored in a variable that is not sensitive (#661).
- The URLs in the HTTP Request's `headers` output (`Location`,
  `Content-Location`, `Link` and `Refresh`) are kept by their scheme,
  host and port only. They can carry a presigned link or an OAuth code
  (#661).
- The agent's debug log names an app request only by its kind. Before, it
  logged the whole request, which can include a plugin setting or a
  connection's URL.
- **Settings › Variables:** *New variable* and a row's *Edit* bring the
  editor into view and put the cursor in its first field. The editor is
  below the table of every variable, often out of the window, so the click
  seemed to do nothing. The scroll is instant when the system asks for
  reduced motion.
- An error about a malformed message between the agent and a plugin host
  no longer repeats what the message says, which may be an action
  parameter or a plugin setting: it names the kind of problem (not valid
  JSON, cut short, a value of the wrong type, a field not allowed or
  missing), its line and column and the message's length. This covers the
  plugin host's report when it stops, the agent's log and the error shown
  for the action. The messages themselves and every plugin are unchanged
  (#660).
- A workflow run never has more than four node threads active at once,
  counting the Loop and Sub-workflow runs nested in it. Before, each
  nested run had four threads of its own, so two Sub-workflow nodes in
  parallel branches could run eight actions at once, and deeper nesting
  many more. A nested node that finds every thread taken now runs on its
  parent's thread instead of waiting, so a run cannot wait on itself.
  The parallel branches of a nested workflow may therefore run one after
  another while other branches hold the threads, and that time counts
  against the Sub-workflow node's timeout (#706).

### Security

- The plugin sandbox uses Wasmtime 50.0.5 (was 50.0.2), which fixes the
  Wasmtime advisories RUSTSEC-2026-0633 to 0644 and 0646 to 0648 (fixed in
  Wasmtime's releases of 2026-12-04) and RUSTSEC-2026-0691 to 0693 (of
  2026-12-17). DeckPilot's engine was not exposed to the last three: it is
  built without async support, without the Winch compiler and without
  garbage collection. Each plugin still runs in its own sandboxed host
  process.
- serde_json 1.0.157 (was 1.0.154) in the app, the agent and the plugin
  runtime, which fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650 (parsing a
  deeply nested value could overflow the stack) and RUSTSEC-2026-0659.
- serde 1.0.230 replaces the yanked 1.0.229 in the app, the agent and the
  plugin runtime.
- The reviewed privileged policy lists the next patch version of each
  privileged official plugin: Docker 0.1.2, Git 0.1.2, Projects 0.3.1,
  Scripts 0.1.1, Workflows 0.1.2 and Workspace 0.1.2. They are the earlier
  versions rebuilt with serde_json 1.0.157 and serde 1.0.230 (the same
  advisories, and the yanked serde 1.0.229, in the plugins' own lock file),
  with exactly the same permissions and privileged constructs, and no
  plugin gains a permission. Their reviewed files are now the bundled
  contracts (below).
- **All eleven bundled plugins are their security rebuilds**, each from
  its signed release: Docker 0.1.2, Git 0.1.2, GitHub 0.2.2, GitLab 0.1.3,
  Jira 0.1.3, Key Effects 0.1.1, Notifications 0.1.3, Projects 0.3.1,
  Scripts 0.1.1, Workflows 0.1.2 and Workspace 0.1.2. Each is the version
  bundled before, built with serde_json 1.0.157 and serde 1.0.230, which
  fix RUSTSEC-2026-0649, -0650 and -0659 and replace the yanked serde
  1.0.229 inside the plugins. Nothing else changes: the same actions,
  settings and permissions. Each installed copy updates at the next start;
  a plugin keeps its grants and its on or off state, and nothing new is
  asked for.

## [0.22.1] - 2026-12-05

**Before you upgrade.** 0.22.1 is a patch release of 0.22.0. There is no
database migration (schema 22 stays), and the plugin store (schema 7),
export payloads (10) and the workflow file format (1) are unchanged.
Upgrading from 0.22.0 needs no backup and no step of its own; upgrading
from an older version is the upgrade of 0.22.0 (`docs/compatibility.md`).

- The app and the agent still speak IPC protocol 28.
- Plugin API unchanged (1.15). The bundled plugins are the ten of 0.22.0,
  with the same versions and bytes, and the Key Effects plugin 0.1.0 (see
  Added), which arrives turned off.
- Terminal sessions on Windows stay off, as in 0.22.0.

### Added

- **Key Effects plugin 0.1.0 is bundled** (`deckpilot.key-effects`, plugin
  API 1.15, its signed release). Its actions *Set key effect*, *Show run
  status* and *Clear key effect* show how a workflow is going on the key
  that started it (or another key of its layout). It arrives turned off:
  it may draw effects on the keys of the layout a run started from, so it
  asks for your consent before it is turned on. Nothing changes until you
  turn it on, and if you removed or turned it off it stays so.

### Fixed

- The Marketplace no longer hides a plugin when the registry briefly fails
  to answer. A single failed request for a plugin's details (a server
  error, a timeout or a dropped connection) left that plugin out of the
  list until the next refresh; the request is now retried once after half
  a second. An answer that fails verification is still refused and never
  retried, and if the registry stays unreachable the plugin is left out as
  before, without a retry for every other plugin.
- The menu bar menu is rebuilt only when what it shows changes. The agent
  replaced the whole menu on every status update, many times during
  startup, so a click on the menu bar icon at that moment could open
  nothing.

### Verification status

- The changes of this release are checked by automated tests and in CI
  only: the released Key Effects 0.1.0 runs in the agent's tests as the
  release bundles it (seeded turned off, refused without consent, and
  after consent a key's workflow on a simulated MK.2 sets its effect on
  that key). **Nothing has been tried on a physical Stream Deck**: key
  effects on a real Stream Deck MK.2 are still not validated
  ([#650](https://github.com/knittingcode/deckpilot/issues/650)), and
  none of the manual checks of this release
  (`docs/release-validation.md` §4j) has been performed yet.
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.

### Known issues

- The known issues of 0.22.0 remain: key effects on a physical Stream Deck
  MK.2 not validated
  ([#650](https://github.com/knittingcode/deckpilot/issues/650)), the
  key effects follow-ups
  ([#649](https://github.com/knittingcode/deckpilot/issues/649)), errors
  that can quote a malformed plugin message or a secret in a URL's path
  ([#660](https://github.com/knittingcode/deckpilot/issues/660),
  [#661](https://github.com/knittingcode/deckpilot/issues/661)), and
  **terminal sessions on Windows** still refused
  ([#611](https://github.com/knittingcode/deckpilot/issues/611),
  [#599](https://github.com/knittingcode/deckpilot/issues/599)).

### Development status (not usable in this release)

- **Terminal sessions on Windows** (ConPTY) are in the code but **off**,
  as in 0.22.0 (`docs/release-validation.md` §4f).
- **Git Providers** and **Calls** remain held: their bundled plugins do
  not ship, their settings stay hidden, and no DeckPilot provides plugin
  API 1.16 yet.

## [0.22.0] - 2026-12-04

**Before you upgrade.** The configuration database goes from schema 21 to
22 after its encrypted backup (`backups/deckpilot-schema21-*.db`): one
new, empty table for key effect profiles, nothing rewritten. A 0.21 agent
refuses the upgraded database and changes nothing; the way back is
restoring that backup. The app and the agent speak IPC protocol 28; an
export that carries your key effect profiles is export payload 10, which
0.21 refuses, and every other export keeps its version. DeckPilot now
provides plugin API 1.15 (key effects for plugins); a plugin that needs it
is reported incompatible by 0.21 and not offered there.

- The plugin store (schema 7) and the workflow file format (1) are
  unchanged.
- An action saved with Run in terminal's new *Completion* (wait) or *Key
  appearance during execution*, and the new Set and Clear Key Effect
  actions, are refused by 0.21.0 and older (reported as invalid or
  unavailable; nothing runs). A profile that uses one of the new
  `workflow.trigger.…` variables outside a `{{ … }}` template (as a whole
  action parameter, or in a workflow's mapping, condition or decision
  options source) cannot be read by 0.21 or older; remove those uses
  before going back.
- The bundled plugins are the ten of 0.21.0, with the same versions and
  bytes; Scripts stays as you left it. *Key Effects*
  (`deckpilot.key-effects`) is listed as a DeckPilot plugin but not yet
  shipped: it arrives, bundled, in 0.22.1.
- Plugin API 1.16 stays reserved for Calls (held) and 1.17 for the
  Scripts extension namespaces; neither is provided.
- Terminal sessions on Windows stay off, as in 0.21.0 (see Known issues).

### Added

- **Key effects for plugins** (plugin API 1.15): a plugin can describe a
  temporary pulsing, flashing or steady border on a key with the new
  `keyEffects` permission, whose scope says which keys it reaches: the key
  that started the run (low), the keys of its layout (medium) or any key
  (high). DeckPilot draws the effect and restores the key; the plugin never
  sends pixels or reaches a device. Each plugin holds at most 8 effects and
  sets or clears at most 5 a second; its effects end with its run, and all
  of them when it crashes or stops. The SDK has `KeyEffect` builders and
  `Context::set_key_effect` / `clear_key_effects`
  ([docs/marketplace/sdk/key-effects.md](docs/marketplace/sdk/key-effects.md)).
- **Key effect profiles** (Settings › Key effects): a profile says how a
  key looks while a command runs (*Running*) and how it ended
  (*Succeeded*, *Failed*, *Cancelled*): a pulsing, flashing or solid
  border, with its colour, opacity, speed, number of flashes, thickness and
  corner radius. The built-in *Terminal status* (a yellow pulse, five green
  or red flashes, two grey ones) cannot be changed; duplicate it, or create
  your own, then rename, edit or delete it. A profile something uses cannot
  be deleted, and the page lists where it is used. Every state has a live
  preview drawn with the device's own timing and compositor; with reduced
  motion it shows one still frame. Values are bounded as the engine bounds
  them, and an effect for how a command ended must end by itself. Profiles
  are kept by the agent (start it to manage them), never stored with the
  effects themselves, and an edit applies to the next run. The Layout
  Designer shows the effects the device's keys show over the same keys,
  from the same timing. Exports carry the profiles the exported
  configuration uses (every one in an export of everything); an import adds
  those it does not have and keeps a local one with the same id
  (docs/key-effects.md, "Effect profiles").
- Workflows know what started them: `{{ workflow.trigger.type }}` (`key`,
  `gesture`, `simulated`, `app`, `schedule`, `lifecycle`, `event`,
  `workSession`, `test` or `other`) and, for a run a key started, the key
  that did: `workflow.trigger.key.id`, `….key.index`, `….gesture` (`press`,
  `release`, `click`, `doubleClick`, `longPress`), `….device.id`,
  `….device.model`, `….page.id`, `….layout.id` and `….profile.id`. They
  are captured at the press, so a page or layout change during the run does
  not move them, the same key on two devices is two keys, concurrent runs
  each keep their own, sub-workflows inherit them, and a paused run keeps
  them across an agent restart. Actions a key runs directly see them too.
  In a run no key started, a key field has no value and the step that
  needs it fails before it does anything (`docs/variables.md` §2.10).

- **Run in terminal can wait for the program in a workflow.** The new
  *Completion* setting is `launch` (start the session and go on, as
  before) or `wait`: the workflow waits for the session without blocking
  DeckPilot and continues with the program's real result. Exit code 0 goes
  on; another exit code, a signal, *Stop* in Terminals, a program
  that could not start, or a session that ended unseen takes the error
  path. Actions saved before have no Completion and keep starting the
  session only; a key never waits. Run in terminal and the Interactive
  Terminal step now give `status` (`started`, `succeeded`, `failed`,
  `cancelled`, `signaled`, `launchFailed`, `lost`), `exitCode` only when
  the program exited by itself, `signal`, `startedAt`, `finishedAt` and
  `durationMs`, so a Condition can branch on them. A program that could
  not start is `launchFailed` with its error code, never exit code 1.
  Cancelling a run that waits for its Run in terminal session stops that
  session. An action saved with Completion is refused by 0.21.0 and older
  (docs/terminal.md, "Execution result and wait mode";
  docs/compatibility.md).

- **Keys can show what an action is doing.** *Run in terminal* has a new
  section, *Key appearance during execution*: ticked, the key that started
  the program pulses yellow while it runs, then flashes green 5 times when
  it exits with 0, red 5 times on another exit code, a crash or a program
  that could not start, and grey twice when it was stopped; then the key
  looks as before. Its configuration is never changed. It is off for every
  existing action and for new ones until you tick it, and it shows only on
  the key that started the program (a key's own action, or a workflow a key
  started), never on another key. Choose *Terminal status* or one of your
  own key appearance profiles. An action saved with it is refused by
  0.21.0 and older (docs/key-effects.md, docs/terminal.md).
- **Set Key Effect and Clear Key Effect** (new module *Key Effects*): a
  workflow can show running, succeeded, failed or cancelled on the key that
  started it (or another key of that page, or a key by its id), with the
  built-in *Terminal status* profile or one of your own, a colour, a
  duration or a persistent
  timeout, and clear its own effects, those of every run of the workflow
  or all of a key's. A run's effects end with the run; results run out
  their own time. A run no key started fails with `no-trigger-key` instead
  of picking a key. With a Condition on Run in terminal's `status`, a
  workflow shows the program's real result: the example is in
  docs/key-effects.md.

### Changed

- **One key id format** (#647). `{{ workflow.trigger.key.id }}`, the Key id
  of Set and Clear Key Effect and a plugin's `{"key": "<id>"}` target are
  the same text (`dk1:<model>#<serial>/<layout>/<page>/<kind>-<index>`,
  docs/variables.md §2.10), read by one parser and only in the exact
  spelling DeckPilot writes, so an id always names exactly one key. A
  second, unescaped form used inside the agent during development (never
  released) is no longer read; ids handed out by `workflow.trigger.key.id`
  read back unchanged.

### Fixed

- An import's summary now names each added key effect profile as it was
  stored. If another window took the planned name (`Deploy (2)`) between
  the preview and the import, the summary said `Deploy (2)` while the
  profile was stored as `Deploy (3)`. Saving a profile also reports the
  update time it stored, and the profile list reads the configuration
  once to find where every profile is used, instead of three times per
  profile (#649).

- `{{ system.device.current.id }}` is now the pressed key's device in a
  workflow started from a key; it had no value there.

- A workflow's "node succeeded" condition (and "previous step
  succeeded/failed" in a workflow made of steps) now follows the node's
  result. A Run Command or Interactive Terminal node that failed by its
  exit code used to count as succeeded, because it kept its outputs for
  the error path. A paused run resumed after a restart decides the same
  way, from the results it stored, including runs paused before this
  change.

- A failed action node now gives the nodes on its error path (or after
  it, with *Continue*) the outputs DeckPilot set for it: `errorCode`
  (`declined`, a launch failure's code, …) and, for Run in terminal,
  `status`, `exitCode` and the session's other results, so a Condition
  can branch on them. Conditions that read these on that path could
  previously never see a value. An action's own data from a failed
  attempt is still never passed on.

- A workflow waiting at an Interactive Terminal step whose program was
  ended by a signal it did not get from you (a crash, an external `kill`)
  no longer waits for you: the step now fails with `terminal-signal` and
  the run takes its error path. Such runs used to ask to retry or mark the
  step as done. A session you stop or close yourself still makes the run
  ask, as before.

- A workflow that waits for its *Run in terminal* program but cannot be
  kept (the database is locked or cannot store it) now stops that program
  and says so, instead of leaving it running with nobody waiting.
- The agent's log no longer says a terminal session was "stopped by the
  user" when DeckPilot stopped it for a cancelled or expired run.
- docs/terminal.md calls the Terminals button *Stop*, as the app does.

- An app older than 0.19 connected to this agent no longer receives
  `workflow.state` and `workflow.revision` in its variable list, which it
  could not read. A preview of one of them (or of a `workflow.vars.<key>`
  spelling) now says it is not a reference, as that app's own agent said.

### Security

- Workflow files (Export workflow) and whole configuration exports no
  longer contain values of what a workflow marks sensitive: a sensitive
  variable's initial value, a sensitive input's default and the fixed value
  a trigger gives it, and text typed for a sensitive variable, output or
  sub-workflow input, and a sensitive text question's typed default
  (references to earlier steps stay). After an import these values are
  empty; type them again before running the workflow. A workflow that lost
  such a value comes in with its triggers paused until you resume them.
  The workflow file format (1) and the export payload are unchanged, and
  files exported before still import (#630).

- Saving a workflow draft or importing a workflow file no longer writes
  the workflow to the agent's debug log: the initial value of a sensitive
  variable and the default of a sensitive input never reach the log. Only
  the request's name is logged, as for answers and test runs.

- A workflow file or a configuration export that cannot be read is
  refused with what kind of problem it has (not valid JSON, cut short, or a
  missing, unknown or wrongly typed field) and, where known, its line and
  column, never with a part of the file: the previous message could repeat
  a value from the file, which may be a secret (#632).

- Error messages no longer repeat what was sent or stored, which may be a
  secret: a request the agent cannot read, a stored document or plugin
  record that does not read, and a JSON body of an HTTP request say what
  kind of problem they have and, where known, its line and column. An
  invalid plugin origin setting, the plugin registry URL and an HTTP
  request's URL are refused without the address; a `Name: value` header,
  a query parameter or a row of name/value pairs is named by its line
  number, also when its name looks like a secret; a credential or script
  parameter that is not a name, a choice that is not offered (the allowed
  ones are still listed), and a mapped workflow value that is not a
  number, true/false or a project key, are refused without the value.
  Error codes and the shape of replies are unchanged (#636).

- The publisher ids `terminal` and `deck`, the ids of two built-in
  modules, are now reserved like the others: a plugin manifest or registry
  publisher that uses them is refused, so no plugin can pass itself off as
  a built-in module. No published plugin used them. A test now checks that
  every built-in module id stays reserved (#648).

### Compatibility

- IPC protocol 28, with two capabilities: `triggerContext` (the
  `workflow.trigger.…` variables) and `keyEffects` (key effect profiles
  and the editor's device mirror). An app of 0.21 connected to this agent
  does not list the new variables and shows no Key effects page and no
  effects in the editor; nothing else it receives changes. This app does
  not send the new requests to an agent of 0.21.
- Export payload 10 marks an export that carries key effect profiles; 0.21
  refuses it instead of importing actions that name profiles it does not
  have. Exports of version 9 and older import unchanged.
- Plugin API 1.15: the `keyEffects` permission (every publisher). An agent
  of 1.14 (0.20.x, 0.21.x) reports a plugin that needs it incompatible.

### Verification status

- The changes of this release are checked by automated tests and in CI
  only. **Nothing has been tried on a physical Stream Deck**: key effects
  on a real Stream Deck MK.2 (timing, colours, the device mirror against
  the device) are not validated yet
  ([#650](https://github.com/knittingcode/deckpilot/issues/650)), and
  none of the manual checks of this release
  (`docs/release-validation.md` §4i) has been performed yet.
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.

### Known issues

- **Key effects on a physical Stream Deck MK.2** have not been validated
  ([#650](https://github.com/knittingcode/deckpilot/issues/650)).
- A persistent effect that a key's own action (not a workflow) sets ends
  only at its timeout (up to 24 hours), with *Clear Key Effect* scope
  *all*, or when DeckPilot restarts; a later press of the same key cannot
  clear it as its own
  ([#649](https://github.com/knittingcode/deckpilot/issues/649)).
- If the end of a run is missed, the key effects a plugin set in that run
  can stay up to their bound of 1 hour (they end when the plugin stops).
- Other follow-ups of the key effects reviews deferred to a later release
  are listed in [#649](https://github.com/knittingcode/deckpilot/issues/649).
- A plugin runtime error about a malformed message can quote part of that
  message ([#660](https://github.com/knittingcode/deckpilot/issues/660)),
  and a secret in a URL's path (not its query) is shown in errors, logs
  and action results
  ([#661](https://github.com/knittingcode/deckpilot/issues/661)).
- **Terminal sessions on Windows** are still refused, as in 0.21.0, and
  with them a repository's **Run**, Run in terminal and the
  **Interactive terminal** workflow step. They are turned on only after
  the checks on a physical Windows 11 computer
  ([#611](https://github.com/knittingcode/deckpilot/issues/611)). For
  those future sessions, a process that the program starts in its very
  first moment may not be ended with the session
  ([#599](https://github.com/knittingcode/deckpilot/issues/599)).
- In CI, the *Plugins in the agent* checks do not yet run for changes to
  a few paths (`docs/examples/**`, `clippy.toml`, `.cargo/**`)
  ([#662](https://github.com/knittingcode/deckpilot/issues/662)); this
  does not affect the application.

### Development status (not usable in this release)

These parts are in the code but unavailable or hidden in this release:

- **The Key Effects plugin** (`deckpilot.key-effects`) is listed as a
  DeckPilot plugin, so its signed release can be made against this
  version, but it is not shipped yet: nothing installs or offers it. It
  arrives, bundled, in 0.22.1.
- **Terminal sessions on Windows** (ConPTY) are in the code but **off**,
  as in 0.21.0 (`docs/release-validation.md` §4f).
- **Git Providers** and **Calls** remain held: their bundled plugins do
  not ship, their settings stay hidden, and no DeckPilot provides plugin
  API 1.16 yet.

## [0.21.0] - 2026-12-03

**Before you upgrade.** The configuration database goes from schema 20 to
21 after its encrypted backup (`backups/deckpilot-schema20-*.db`): three
work session settings with defaults (a 5 s confirmation window, time
counted from the key press, hold the key to check). No session, interval
or history entry is rewritten, and an active session keeps its own start.
A 0.20.x agent refuses the upgraded database and changes nothing; the way
back is restoring that backup. The app and the agent speak IPC protocol 27;
an export whose Work Session keys use a new rule name is export payload 9.

- The plugin store (schema 7) and the workflow file format (1) are
  unchanged.
- DeckPilot still provides plugin API 1.14. The bundled plugins are the
  ten of 0.20.0, with the same versions and bytes; Scripts stays as you
  left it (off until you consent).
- Terminal sessions on Windows stay off, as in 0.20.0 (see Known issues).

### Added

- Layout Designer: each gesture of a key (click, double click, long press,
  …) has a compact card of the same size whatever it is set to: the
  gesture, the action it runs, that action's type and one row of status
  marks (needs configuration, overridden parameters, its own label, the
  key's own timing, why it may not run), each explained in a tooltip and
  to assistive technology. A double click on a card, Enter or Space on a
  focused card, or its pencil opens the gesture's action editor in place
  of the device preview: the label, the steps or saved action and the
  parameter overrides, with Cancel and Save. A click only focuses a card,
  nothing on a card runs an action, and an empty card offers *Add action*,
  which moves to the Action Library's search.
- The key's double-click window and long-press time are set in the double
  click's and the long press's editors, validated (an invalid time is
  never saved as another value) and saved with the gesture; they are still
  stored with the key. Unsaved values in the editor ask before a gesture
  switch, Back, Escape, removing or replacing the gesture's action, and
  before changing the profile, device or layout, leaving or quitting.

### Changed

- **Work Session: ending the day.** The end of a session is now a
  confirmation window: hold the Work Session key to run the end check;
  when it passes, the key counts down ("Confirm end 5…1") and one click
  before the end of the countdown finishes the session, at the moment of
  the press. The window lasts 5 s by default (2–60 s in the Work Session
  settings), is enforced to the moment on the agent's own timer and again
  at the press, and closes on a restart, a sleep, a changed clock or
  setting, or a new check. A late, stale, repeated or simultaneous click
  never finishes; a window that closed leaves the session running, with
  *Expired* on the key, and holding the key opens a fresh one.
- **Time counts from the key press** by default, through the start
  workflow (this reverses design decision D10). *Count time from* in the
  Work Session settings keeps the previous behaviour (from the end of the
  start workflow). Existing profiles count from the press after the
  upgrade; finished sessions keep the times they were recorded with.
- A click on the Work Session key while working shows what to do next and
  never touches the timer. Which gesture runs the end check (hold the key,
  or double-click it) is a Work Session setting and a rule of the key, no
  longer fixed by whether a verification workflow is set.
- A start workflow that fails, is cancelled or is interrupted by a restart
  no longer ends the session: the session and its time go on, and the key
  shows what failed (the failed actions in the app). Hold the key to
  retry, click it to acknowledge. A failed or rejected end check works the
  same way.
- A start or end check workflow that stops for a question, an Ask policy
  or a consent now waits for your answer (the key says *Answer in app*)
  instead of counting as a failure.
- The Work Session key shows its state with a colour and an icon (failed,
  expired, finished with the session's duration), in English or Polish.
- The guards between key presses are shorter (300 ms after the window
  opens, 400 ms between operations, 1 s between a finish and the next
  start), so they do not take the confirmation window.
- Scripts bridge and terminal sessions: Windows programs that act as
  another user (`psexec`, `paexec`, `nsudo`) and WSL's launchers (its
  `System32\bash.exe`, `wslhost`, the distributions' `ubuntu*.exe`,
  `debian.exe`, …) now never run, like `runas` and `wsl`. A stored plugin
  grant record that names one of them fails validation and, as any
  invalid record, grants nothing. Windows programs that run what they are
  given (`conhost`, `forfiles`, `wmic`, `msiexec`, `regsvr32`, `msbuild`,
  `schtasks`, `wt`, `bitsadmin`, …) count as such: a grant naming one is
  as broad as a shell, and values of variables never reach one in a
  terminal session. The names are compared on every system, as before,
  wherever these lists apply: workflows' Run Command and
  `system.run-command` (a value from a variable never reaches such a
  program), workflow validation and the Scripts grants; on macOS and
  Linux only a program with exactly such a name (`wt`, `control`, a bare
  `ubuntu` or `debian`) is affected.
- Workflows on Windows: Run Command refuses a program whose name ends in
  a dot or a space (Windows drops them, so `deploy.bat.` would run
  `deploy.bat`), and tells a batch file by the file the path resolves to,
  so a batch file never runs through `cmd /c` however it is written.
- Terminal sessions: the environment a session is started with may no
  longer set .NET's profiler and runtime settings (`COR_ENABLE_PROFILING`,
  `COR_PROFILER*`, `CORECLR_*`, `COMPLUS_*`, and `DOTNET_*` except where
  the `dotnet` tool finds the runtime and its own messages), which load
  code into a program, as `LD_*` and `DYLD_*` already were not.
- The workflow builder runs on React Flow 13. A selected connection stays
  under the step cards and fitting the view keeps the same margin, as
  before. The canvas is now always dark like the rest of the app; before,
  it turned light when the operating system used a light appearance.
- A workflow that passes a sensitive output of an earlier step (a
  sensitive question answer or input, or a sensitive action or
  sub-workflow output) into Run in terminal's command, program, arguments,
  working folder or title now fails that step with
  `terminal-sensitive-value`, as `docs/terminal.md` describes, instead of
  running it. Steps that may take a sensitive value (for example a request
  header) still receive it.

### Compatibility

- IPC protocol 27 (capability `workSessionConfirmation`): the Work Session
  settings gain `confirmWindowMs`, `countFrom` and `verifyGesture`, the
  session gains `counting`, `confirmation`, `completed` and `waiting`. An
  app of 0.20 gets the session and settings as it knew them and keeps the
  new settings when it saves; this app does not send them to an agent of
  0.20 (it shows the approval lifetime there instead), and says the agent
  must be restarted to set them.
- The approval lifetime setting is no longer used; the confirmation window
  replaces it.
- Export payload 9 marks an export whose Work Session keys use a rule
  with a state or operation of 0.21 (`failed`, `expired`, `completed`,
  `status`, `retry`, `acknowledge`); 0.20 refuses it instead of failing on
  it. Every other export keeps its version.

### Fixed

- Workflow commands (Run Command): when the agent stops, what is still
  running after its 5 s wait is ended at once with everything it started
  (its process group on macOS and Linux, its job on Windows) instead of
  only being reported. On Windows a command now starts in a job object of
  its own before it runs, so a process whose parent already exited ends
  with it too; a command that cannot be put in its job does not run.
  Descendants that leave the process group on macOS and Linux (`setsid`,
  daemons) are still not reached; `docs/terminal.md` describes this.
- Run Command and the Interactive terminal step: a working folder taken
  from a variable or an earlier step's output that turns out empty or
  blank now fails the step (`command-invalid-folder`) instead of running in the home
  folder. A working folder left empty in the step itself still means the
  home folder.
- macOS and Linux: a program given by name is found on `PATH` as the
  first file that can run, as a shell finds it; a file without execute
  permission earlier on `PATH` no longer hides it.

### Security

- Locking with the system key: a lock (by you, a policy, the screen lock,
  sleep or idle time) now always stands until you unlock with the
  authentication DeckPilot asks for after a lock. Before, an unlock under
  way when the lock happened could reopen the configuration without it.
- Sensitive values from earlier workflow steps (sensitive question
  answers and inputs, sensitive action and sub-workflow outputs) now stay
  marked sensitive when they reach an action's parameters, whether through
  a mapping or a reference in the action itself. They are left out of the
  step's report and never reach a terminal program or a title (see
  Changed).
- Answers to workflow questions, test-run inputs and plugin dialog answers
  are no longer written to the agent's debug log.

### Verification status

- The changes of this release are checked by automated tests and in CI
  only. **Nothing has been tried on a physical Stream Deck**, and none of
  the manual checks of this release (`docs/release-validation.md` §4h) has
  been performed yet.
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.

### Known issues

- **Terminal sessions on Windows** are still refused, as in 0.20.0, and
  with them a repository's **Run**, Run in terminal and the
  **Interactive terminal** workflow step: the agent refuses every start
  and the Terminal module is shown as unavailable. They are turned on only
  after the checks on a physical Windows 11 computer
  ([#611](https://github.com/knittingcode/deckpilot/issues/611)).
- For those future Windows sessions, a process that the program starts in
  its very first moment may not be ended with the session
  ([#599](https://github.com/knittingcode/deckpilot/issues/599)). It does
  not affect this release, where Windows sessions are refused.

### Development status (not usable in this release)

These parts are in the code but unavailable or hidden in this release:

- **Terminal sessions on Windows** (ConPTY) are in the code and tested
  by the Windows CI, but **off**: on Windows the agent still refuses
  every session, from Terminals, keys and Interactive Terminal steps, and
  the Terminal module is shown as unavailable, as in 0.20.0. They are
  turned on only after the checks on a physical Windows 11 computer
  (`docs/release-validation.md` §4f). The Windows-only rules that will
  apply then are in place: cmd.exe and PowerShell never receive values of
  variables, a batch file is refused however its name is written, and a
  program starts as the file it was judged to be.
- **Git Providers** (with Settings › Connections, linking a repository to
  a remote and importing the server of the old GitHub or GitLab plugin)
  and **Calls** remain held: their bundled plugins do not ship, and their
  settings stay hidden.
- **Calls**: DeckPilot does not watch the microphone, and Microsoft Teams
  can only be detected, not controlled (`docs/calls.md`).

## [0.20.0] - 2026-12-03

**Before you upgrade.** There is no database migration (schema 20 stays),
and the plugin store (schema 7), export payloads (8) and the workflow file
format (1) are unchanged. Upgrading from 0.19.1 needs no backup and no
step of its own; upgrading from an older version is the upgrade of 0.19.0
(`docs/compatibility.md`).

- The app and the agent still speak IPC protocol 26.
- DeckPilot provides plugin API 1.14 (0.19.1 provides 1.13). The bundled
  plugins are the nine of 0.19.1, with the same versions and bytes, plus
  Scripts 0.1.0, which arrives **disabled** and runs nothing until you
  consent to its permissions. 0.19.x, which provides plugin API 1.13,
  does not run Scripts.
- Run in terminal actions saved before keep their Program and Working
  folder unchanged. An action that uses a System program or a folder
  written as a path is reported as invalid by 0.19.x and runs nothing
  there.
- Values of variables reach a shell chosen as a System program only with
  the existing shell opt-in (Settings › Modules › Terminal, *Shells that
  may receive values from variables*).

### Added

- Plugin API 1.14: the agent provides the Scripts host bridge and
  connections to DeckPilot's own plugins shipped inside the app, the
  Scripts constructs to the Scripts plugin alone and only as its reviewed
  privileged policy entry lists them. For community plugins 1.14 adds only
  the `javascript` language of a code parameter. An older DeckPilot reports a plugin that
  needs 1.14 as incompatible and never installs it.
- The Scripts plugin (`deckpilot.scripts`) is an official DeckPilot plugin:
  it is never taken from a plugin registry.
- DeckPilot bundles Scripts 0.1.0 (plugin API 1.14), its signed release.
  It arrives disabled: it can read and write files, run programs and
  shells for the scripts you allow, so it asks for your consent before it
  is turned on, and nothing of it runs until you give it.
- Run in terminal: the Program has three modes. **System program** picks
  an executable on this computer (for example `/usr/bin/bash`) from a
  searchable list of the allowed executables, by path, by name on `PATH`
  or with *Browse…*, without setting up a Projects resource. **Active
  project resource** and **Fixed resource** work as before. The editor
  shows where the program resolves, whether it may run, and offers to
  allow it after a confirmation; nothing is allowed silently.
- Run in terminal: the action editor previews what runs (program, each
  argument whole, working folder, permission) for the active project,
  with sensitive values hidden and unresolved variables shown as errors.
- Run in terminal: the Working folder can be a folder on this computer or
  a variable such as `{{ projects.current.repositories.www.path }}`, besides
  a project or fixed resource. A folder that does not exist fails the run;
  it is never created or replaced by the home folder.

### Changed

- Exporting a workflow to a file leaves out a Run in terminal working
  folder written as a path of this computer, as it already leaves out the
  program and its arguments.

### Verification status

- The three Program modes are checked by automated tests of the core, the
  agent and the app with fixture data only: a real agent with a mock
  Stream Deck MK.2 and a stand-in `bonprix` script. A key with System
  program `/usr/bin/bash` (`/bin/bash` on macOS) and Arguments `-lc` and
  `bonprix start fr --allow-local-cert` starts nothing before `bash` is
  allowed and afterwards runs exactly those two arguments; a project's
  working folder with a space, a missing variable, and project variables
  with and without the shell opt-in are covered as well.
  **Nothing has been tried on a physical Stream Deck, and nothing with the
  real `bonprix`.**
- Scripts 0.1.0 is the signed release, verified with both pinned
  publisher keys when DeckPilot is built. Automated tests run the
  released module in the real agent: a fresh install seeds it disabled,
  nothing runs before consent (also after a restart), and after consent a
  script reads and writes inside its folder grant and is refused outside
  it; an agent of plugin API 1.13 refuses it. The consent dialog, enabling
  Scripts in an installed build and the upgrade of a real 0.19.1
  installation have not been tried by hand.
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.

### Known issues

- When the agent stops, it waits up to 5 seconds for programs that
  workflow steps started and then only warns about any still running; on
  Windows a program's own child processes can outlive it. Follow-up:
  [#591](https://github.com/knittingcode/deckpilot/issues/591) (fix in
  progress, [#601](https://github.com/knittingcode/deckpilot/pull/601),
  not in this release).
- **Terminal sessions on Windows** are still refused, and with them a
  repository's **Run**, Run in terminal (all three Program modes) and the
  **Interactive terminal** workflow step: the agent refuses every start
  and the Terminals page is not offered. Windows sessions wait for a test
  on a physical Windows 11 computer
  ([#577](https://github.com/knittingcode/deckpilot/pull/577)).
- For those future Windows sessions, a process that the program starts in
  its very first moment may not be ended with the session
  ([#599](https://github.com/knittingcode/deckpilot/issues/599)). It does
  not affect this release, where Windows sessions are refused.

### Development status (not usable in this release)

These parts are in the code but unavailable or hidden in this release:

- **Git Providers** (with Settings › Connections, linking a repository to
  a remote and importing the server of the old GitHub or GitLab plugin)
  and **Calls** remain held: their bundled plugins do not ship, and their
  settings stay hidden.
- **Calls**: DeckPilot does not watch the microphone, and Microsoft Teams
  can only be detected, not controlled (`docs/calls.md`).

## [0.19.1] - 2026-12-02

**Before you upgrade.** 0.19.1 is a patch release of 0.19.0. There is no
database migration (schema 20 stays), and the plugin store, export
payloads and the workflow file format are unchanged. Upgrading from
0.19.0 needs no backup and no step of its own; upgrading from an older
version is the upgrade of 0.19.0 (`docs/compatibility.md`).

- The app and the agent still speak IPC protocol 26.
- Plugin API unchanged (1.13); the nine bundled plugins are those of
  0.19.0, with the same versions and bytes.
- The Terminal module has a new machine-specific setting,
  `variableShellAllowList` (Settings › Modules › Terminal, *Shells that
  may receive values from variables*), empty by default. It is never
  exported or imported, and an older agent ignores it and keeps refusing
  values of variables into a shell.
- An action saved by 0.19.0 with a reference typed as text (for example
  `{{ projects.current.start_command }}` in Arguments) is refused until
  you open it and choose *Use as variables* (see Fixed).

### Fixed

- Run in terminal with Program `bash` and Arguments `-lc` and
  `{{ projects.current.start_command }}` ran `bash -lc` with the braces as
  written and failed with `{{: command not found`. A reference typed or
  pasted into a text or list parameter (Arguments, Command) is now saved
  as a variable, like one picked from the list; each list item has the
  `{{` autocomplete and the picker. Under the field, each reference shows
  its value for the active project and the field shows the value the
  action runs with, sensitive values redacted.
- An action saved by 0.19.0 with such text no longer runs it with its
  braces: Run in terminal refuses it before anything starts
  (`terminal-literal-reference`) and says how to fix it, and the editor
  shows a warning with *Use as variables*, which converts it in one click.
  *Use as literal text* keeps other text as typed.
- The Terminals page shows the arguments a session started with as whole
  arguments (quoted when they contain a space).

### Added

- Settings › Modules › Terminal › *Shells that may receive values from
  variables*: off by default. A shell is added only from the allowed
  executables, after a warning. Such a shell, chosen as the Program, may
  receive values of variables as Arguments, each value one whole argument
  on its own line (never split, quoted or joined with other text), never a
  value from another step, an empty value or a sensitive value. Removing
  the shell from the allowed executables removes it from this list too. Without it, values of
  variables into a shell stay refused, and the message names the setting.
  With it, the reported configuration runs PLG's `bonprix start --plg`,
  FRG's `bonprix start --frg`, and Shared's default (`docs/terminal.md`).

### Changed

- Run in terminal never passes a value of a sensitive variable to a
  program, its arguments or its working folder
  (`terminal-sensitive-value`), including one a workflow node maps into
  them.
- In a one-per-line parameter such as Arguments, the spaces written around
  a reference alone on its line are no longer part of the argument.

### Verification status

- The fix and the shell opt-in are checked by automated tests of the
  core, the agent and the app with fixture data only: the bundled
  Projects plugin with PLG, FRG and Shared, and a stand-in `bonprix`
  script that prints the arguments it received. With the opt-in, PLG's
  run receives exactly `-lc` and `bonprix start --plg`; without it, the
  run is refused; a 0.19.0-saved literal reference, an empty value and a
  sensitive value are refused before anything starts.
  **Nothing has been tried on a physical Stream Deck, and nothing with the
  real `bonprix`.**
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.

### Known issues

- When the agent stops, it waits up to 5 seconds for programs that
  workflow steps started and then only warns about any still running; on
  Windows a program's own child processes can outlive it. Follow-up:
  [#591](https://github.com/knittingcode/deckpilot/issues/591).
- **Terminal sessions on Windows** are still refused, and with them a
  repository's **Run**, Run in terminal (this fix included) and the
  **Interactive terminal** workflow step: the agent refuses every start
  and the Terminals page is not offered.

## [0.19.0] - 2026-12-02

**Before you upgrade.** Upgrading to 0.19.0 migrates the configuration
database from schema 18 to 20 in one step: 19 adds project variables, 20
adds workflow revisions and drafts and the event occurrences that already
started a workflow. An encrypted backup is written first:
`backups/deckpilot-schema18-*.db` next to the configuration database. The
plugin store is not changed. The migration is forward-only: a 0.18.0
agent does not open the upgraded database and leaves it unchanged, and
downgrading to 0.18.0 requires restoring that backup by hand. Changes made
after the upgrade are not in the backup, including project variables,
workflow revisions and drafts, and runs paused since. Profiles, projects,
actions, workflows and plugins are kept by the upgrade; every workflow
becomes its revision 1, and nothing is reset (`docs/compatibility.md`).

- The app and the agent speak IPC protocol 26. Update both together (the
  in-app update does); an older app still works with the new agent for
  everything it knows and can see and cancel every paused run.
- Exports with project variables are payload version 7, and exports with
  decision workflows (graph format 2, business states, an icon or a
  turned-off workflow) are version 8. 0.18.0 refuses such a file instead
  of dropping what it does not know. Any other export keeps its version,
  and older exports still import.
- A single workflow can be exported as a workflow file (format 1).
- **Behaviour change:** a variable's value that contains a line break no
  longer fills a one-per-line parameter such as Run in terminal's
  arguments: the run fails with a clear message instead of passing extra
  arguments. This also applies to shared variables.
- Plugin API unchanged (1.13); no bundled plugin changes.

### Added

- Projects › Variables: values every project has, such as the command that
  starts it, with a default for every project and a value of its own per
  project (Own value, an empty text included). Types are text, number,
  yes/no, command (a program and its arguments) and secret reference (the
  name of a stored credential), plus the built-in `environment`. Each
  project shows the value it will use. The Projects plugin's configure page
  leads to Projects › Variables.
- Workflows and actions can use project variables:
  `{{ projects.current.<key> }}` reads the active project's value (its
  own, else the default). The variable picker and the `{{` autocomplete
  offer them where they fit. A running or paused workflow keeps the
  values it started with, also across a project switch and a restart. A
  repository's remote URL can be read as
  `projects.current.repositories.<key>.remoteUrl`.
- Run in terminal can take its program and arguments from one list,
  **Command**, for example a project's `{{ projects.current.command }}`:
  FRG's `bonprix start --frg` starts bonprix with two arguments. The
  program must still be allowed in the Terminal settings, keys must still
  be allowed to start sessions, and the audit names only the program.
  Values from variables or earlier workflow steps are never passed to a
  shell or an interpreter, and a step's output with a line break never
  adds arguments to a program.
- *Meeting ended (manual)* key action: pressing it starts the workflows
  whose trigger is "Meeting ended (manual key)", and a workflow waiting
  for the meeting to end continues. Pressing it again within 30 seconds
  starts the workflow once (a press after that is a new occurrence).
  DeckPilot never detects the end of a meeting by itself and never
  controls a call. The event is
  named the same in triggers, in Wait for Event and in the run view.
- Decision workflows in the workflow editor:
  - **Choice** from a command's, an HTTP response's or a variable's output,
    with a preview of the options; values read from a program's or a
    service's output are shown only when you allow it, and a secret never.
  - **Run command:** runs one of your command-line tools with its output
    captured. The first time a program runs, DeckPilot asks you to allow
    it (exactly the file you were shown); the audit log records which
    program ran, never its arguments or output. Running commands must be
    allowed in Settings › Modules › System. Exit codes that count as
    success can be entered as a list.
  - **Interactive terminal** (not on Windows): opens a program in a
    terminal session and continues when it ends; you can also go on while
    it runs.
  - **Build URL** from a configured base URL, each part encoded, never
    leaving the base's address; **Wait for event**, **Wait for user**,
    comparisons and and/or/not conditions; date and time questions,
    optional questions with defaults and questions asked only when a
    condition holds; checklist items from data and a deadline (the
    checklist ends through Overdue when it passes); business states and
    transitions.
  - Problems are shown on the nodes and in the problems list, with what
    to do.
- Workflow revisions: every save publishes a new revision, and new runs
  start on it while a run keeps the revision it started with. A draft is
  kept apart until it is published; saving an edited draft publishes it.
  Older revisions can be opened and restored (as a new revision), and the
  list says when runs are still on older revisions.
- Workflows get an icon and can be turned off (a turned-off workflow keeps
  its keys and triggers, and nothing starts it).
- Workflow files: one workflow can be exported to a file and imported from
  one. The file never contains programs, their arguments or secrets. An
  import arrives as a draft that nothing runs and no trigger starts until
  you publish it, and the editor lists what to set up on this computer
  (commands, actions, project variables). A file from a newer DeckPilot
  asks you to update.
- Paused workflow runs (Pending tasks) can ask you to pick from options
  read from a command's output, to allow a program, to confirm opening a
  link, and what to do after a failed or interrupted step. They show your
  previous answers (sensitive ones masked), can go back to the previous
  question when nothing was opened or changed since, say which revision
  they run on, can open the terminal a workflow started, and show when a
  checklist is due or overdue. You can keep several paused runs of a
  workflow you started yourself.
- Test runs: a workflow (its current revision, or its draft) can be run
  with mock results, without real side effects unless you allow them.

### Changed

- A run that stopped while a step was acting asks you what to do instead
  of repeating it; a step that would act on your computer never starts
  unless its progress could be saved first. After DeckPilot restarts, a
  workflow waiting for a terminal asks how to go on instead of opening
  the terminal again.
- An event that already started a workflow does not start it again after
  DeckPilot restarts.
- Stopping DeckPilot stops the programs workflow steps started, and a step
  of a workflow that was stopped never starts its program afterwards.
- Importing a configuration never brings in a workflow command or starts
  such a workflow by a trigger, whatever DeckPilot wrote the file. Commands
  stored in project variables never leave this computer.
- Projects › Variables: a saved variable's key does not change (add a new
  one and delete the old one instead); deleting one names the projects
  that lose their own value; a pattern is matched anywhere in the value;
  saving refuses a list that was changed elsewhere since it was opened.

### Verification status

- Project variables (the owner's FRG, PLG and Shared: `bonprix start --frg`,
  `bonprix start --plg`, Shared inheriting `bonprix status`; overrides; a
  project switch during runs; a restart) and decision workflows (the
  owner's "After Meeting" with its CoreDev, Scrum and HR branches; a
  Planning branch as a new revision; a restart and a killed agent during a
  command; refusals, timeouts, cancelling, no shell injection and no
  secret in history) are checked by automated tests of the core, the
  agent and the app with fixture data only: a stand-in `bonprix` that
  prints three tasks, and `https://jira.example.test` as the JIRA base URL.
  **Nothing has been tried on a physical Stream Deck, and nothing with the
  real `bonprix`, JIRA, Microsoft Teams or an IDE.**
- The upgrade to schema 20 is tested from the released database fixtures
  kept in the repository (0.5.0 to 0.8.1, plus 0.13.0 and 0.14.0 for
  projects); there is no fixture of a 0.18.0 database yet.
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.

### Known issues

- When the agent stops, it waits up to 5 seconds for programs that
  workflow steps started and then only warns about any still running; on
  Windows a program's own child processes can outlive it. Follow-up:
  [#591](https://github.com/knittingcode/deckpilot/issues/591).

### Development status (not usable in this release)

These parts are in the code but unavailable or hidden in this release:

- **Terminal sessions on Windows**, and with them a repository's **Run**,
  Run in terminal and the **Interactive terminal** workflow step: the
  agent refuses every start and the Terminals page is not offered.
- **Scripts** and **Git Providers** (plugin API 1.14, with Settings ›
  Connections, linking a repository to a remote and importing the server
  of the old GitHub or GitLab plugin) and **Calls** remain held: their
  bundled plugins do not ship, and their settings stay hidden.
- **Calls**: DeckPilot does not watch the microphone, and Microsoft Teams
  can only be detected, not controlled (`docs/calls.md`).

## [0.18.0] - 2026-12-01

**Before you upgrade.** Upgrading to 0.18.0 migrates the configuration
database from schema 17 to 18 (a project's default IDE). An encrypted
backup is written first: `backups/deckpilot-schema17-*.db` next to the
configuration database. The plugin store is not changed. The migration is
forward-only: a 0.17.0 agent does not open the upgraded database and
leaves it unchanged, and downgrading to 0.17.0 requires restoring that
backup by hand. Changes made after the upgrade are not in the backup,
including the IDEs, working folders and commands you set since. Profiles,
projects, actions, workflows and plugins are kept by the upgrade; nothing
is reset (`docs/compatibility.md`).

### Added

- Projects: each repository of a project can have an IDE (the system
  default, PhpStorm or VS Code), a working folder inside its folder and
  commands, and a project can have a default IDE that its repositories
  use unless they name their own. The Projects page shows whether
  PhpStorm and VS Code were found on this computer and where; a different
  program and its arguments (one per line, passed as they are, never
  through a shell) can be chosen instead. A repository's remote URL can
  be typed by hand (`https://`, `http://`, `ssh://`, `git://` or
  `user@host:path`, never with a password). Each repository's folder says whether it is found, missing, not set
  on this computer or not a folder.
- Projects page: **Open** opens a saved repository in its IDE (the
  repository's, else the project's default, else the system's handler).
  **Run** starts one of a repository's commands as a Terminal session in
  its working folder (macOS and Linux), with the same **Allow and start**
  step as Terminals › New session for a program that is not allowed yet;
  on Windows Run is unavailable and says why.
- Projects page: **Move up** and **Move down** change the order in which
  the next and previous project are chosen, without dragging. Dragging
  still works.
- Projects plugin 0.3.0, bundled: the action **Open repository** opens a
  repository of the active project (by its key, for example `www`) in the
  IDE set for it, so one key opens the right folder in the right IDE for
  whichever project is active. When the active project has no repository
  with that key, the action fails with a message such as "WWW is not
  configured for Shared". It needs plugin API 1.13, which this version provides; an
  earlier DeckPilot never installs it.
- Plugins: DeckPilot provides plugin API 1.13: `repository.open` opens a
  project's repository in its IDE, for DeckPilot's own Projects plugin,
  only with the `resources` permission with `open` and only in runs you
  started (a key press, not a schedule or an event).

### Changed

- Projects: an installed Projects 0.2.0 follows the app update to 0.3.0
  at the next start and keeps working with the permissions already
  granted, also when it is turned off (it stays off). Opening
  repositories waits until you allow "open resources" (`resources:open`)
  in the plugin's permissions in Marketplace › Installed; nothing is
  granted automatically, and until then **Open repository** is refused
  while every other Projects action works; the permission is listed as
  not granted. Taking "open resources" back later works the same way:
  only **Open repository** is refused again.
- Export and import: an IDE's program and arguments and a repository's
  commands belong to this computer. They are never exported, an import
  drops any it finds, and an import that replaces projects drops them for
  those projects. The IDE kind and the working folder are exported. An IDE
  kind this version does not know (from a newer DeckPilot) is kept and
  opens like the system default.
- Plugin developers: the Scripts constructs move from plugin API 1.13 to
  1.14, which no release provides yet.

### Verification status

- Repository IDEs, working folders, commands and remote URLs typed by
  hand are checked by automated tests of the core (IDE detection and
  launch plans with stand-in programs in folders with spaces and
  non-ASCII letters; no IDE is started), the storage upgrade to schema 18
  from every released database fixture, export and import, and the
  Projects page (a test that sets up PLG, FRG and Shared with six
  repositories through the page).
- The owner's scenario (PLG, FRG and Shared; next and previous; opening
  `www` in PhpStorm for PLG and in VS Code for FRG; "not configured" for
  Shared; the active project after a restart; the update from Projects
  0.2.0) runs in automated tests against the real agent with the signed
  Projects 0.3.0, recording what would be opened instead of starting an
  IDE. **It has not yet been tried on a physical Stream Deck, and opening
  a repository has not yet been tried with an installed PhpStorm or VS
  Code.**
- Projects 0.3.0 is the signed release, verified with both pinned
  publisher keys when DeckPilot is built.
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.

### Development status (not usable in this release)

These parts are in the code but unavailable or hidden in this release:

- **Terminal sessions on Windows**, and with them a repository's **Run**:
  the agent refuses every start and the Terminals page is not offered.
- **Scripts** and **Git Providers** (plugin API 1.14, with Settings ›
  Connections, linking a repository to a remote and importing the server
  of the old GitHub or GitLab plugin) and **Calls** remain held: their
  bundled plugins do not ship, and their settings stay hidden.
- **Calls**: DeckPilot does not watch the microphone, and Microsoft Teams
  can only be detected, not controlled (`docs/calls.md`).

## [0.17.0] - 2026-12-01

**Before you upgrade.** Upgrading to 0.17.0 migrates the configuration
database from schema 16 to 17 (paused workflow runs). An encrypted backup
is written first: `backups/deckpilot-schema16-*.db` next to the
configuration database. The plugin store is not changed. The migration
is forward-only: a 0.16.0 agent does not open the upgraded database and
leaves it unchanged, and downgrading to 0.16.0 requires restoring that
backup by hand. Changes made after the upgrade are not in the backup,
including workflow runs paused since and their history. Profiles,
actions, workflows and plugins are kept by the upgrade; nothing is reset
(`docs/compatibility.md`).

### Added

- Terminals (macOS and Linux): programs DeckPilot runs in a terminal
  session belong to the background agent and keep running when the
  window closes. The new Terminals page lists them and shows the chosen
  one in a terminal: what you type goes to the program, a hidden field
  under it sends a password followed by Enter without showing it, and
  **Interrupt** (Ctrl+C), **Stop** (after a confirmation) and, once it
  has ended, **Remove** control the session. New session starts a program with its arguments
  and working folder. A key starts one with *Run in terminal*, once
  Settings › Modules › Terminal allows keys to start sessions (off by
  default). Only programs on this computer's list of allowed executables
  run (empty by default; when a program is not on it, New session offers
  **Allow and start**, which adds exactly that file); programs that act as
  another user (`sudo` and the like) and container runtimes never run,
  and no shell is used unless you choose one as the program. Clipboard,
  title and link sequences from the program never reach the app. Starts,
  refusals, interrupts, stops and exits are recorded in
  `terminal-audit.jsonl` in the log folder, never with arguments, what was
  typed or the output; sessions are kept in memory only. An update or a
  restart of the agent ends running sessions. Not available on Windows
  yet (see "Development status").
- Marketplace: DeckPilot's own bundled plugins are listed in Discover and
  search also when they are not installed, so the Projects plugin can be
  installed on a computer that never had it: **Install** adds DeckPilot's
  own verified copy with its low-risk permissions only, and the usual
  permission review opens before it is turned on. Nothing is installed
  automatically; a plugin you removed or turned off stays so and is
  offered as **Restore**, and a later migration of your projects keeps
  the copy you installed.
- Workflow editor: a list of the workflow's problems. Clicking one selects
  its node or connection and brings it into view. Connections that break
  the graph's rules (into the start node, a second connection from one
  output or into one node, a cycle) are drawn as broken, with the reason.
- Workflow editor: ⌘X cuts and ⌘D duplicates the selected nodes (Ctrl+X
  and Ctrl+D on Windows and Linux).
- Projects plugin 0.2.0, bundled: a project's repositories as variables,
  `projects.current.repository` (the default repository) and
  `projects.current.repositories` (every repository, by key), read member
  by member, for example `{{ projects.current.repository.name }}` or
  `{{ projects.current.repositories.cms.remote.defaultBranch }}`. A
  folder path and a remote URL are never shown on a key. An installed
  Projects 0.1.1 is updated to 0.2.0 at the next start and keeps its
  permissions: 0.2.0 asks for no new one. It needs plugin API 1.12, which
  this version provides; an earlier DeckPilot never installs it.
- Plugins: DeckPilot provides plugin API 1.12, typed repository variables
  for DeckPilot's own Projects plugin (other plugins cannot use them).
- Workflows can ask and wait: a **Question** (yes/no, a confirmation,
  one or several of a list of options, which can be the profile's
  projects, a text or a whole number), a **Checklist** (1 to 32 items,
  required or optional, items shown only under a condition, labels with
  values from the run) and a **Wait** (1 minute to 7 days). The run pauses
  there without blocking anything else and continues from where it
  stopped once you answer, tick the items or the time has passed, also
  after closing the app, restarting the agent or the computer. A paused
  run keeps the version of the workflow it started with, even if the
  workflow is edited or deleted meanwhile. Answer it in Workflows ›
  Pending tasks; a notification says when a workflow waits for you.
  Ticking an item records it in the run only and completes nothing in
  another system. A text answer can be marked sensitive: it is never
  shown in the history. Example: `docs/examples/daily-scrum.workflow.json`.
- Workflow builder: Question, Checklist and Wait nodes can be configured,
  with a separate branch for each option of a choice.
- Workflow editor: a paused run is shown on the canvas, its nodes marked
  "Waiting for you". A paused run can be cancelled from the run history,
  and it no longer shows as interrupted in the status bar.

### Changed

- Workflows: a workflow that waits for an answer does not start again (by
  key, app, schedule or event) until that run is answered or cancelled; a
  key that tries says so. At most 64 runs per profile wait at a time, and
  a paused run nobody answers for 30 days is cancelled.
- Lists and searches follow one rule. Lists sorted by name (Marketplace
  collections, categories and the catalog, module settings pages,
  workflows in the Device Editor's library, variable owners, the Action
  Library's categories) use the window's language with numbers by value,
  as the Installed list and Settings tables already did. Every search (the
  Device Editor's library, the action type chooser, the title variable
  picker, choice dialogs, the Marketplace, Settings, the Action Library,
  Settings › Layouts) finds an entry that holds every word typed, in any
  order; some searches needed the words in the order of the name.
- Plugins: a bundled plugin that needs a newer plugin API than this
  DeckPilot provides is no longer installed at start-up (it stayed
  installed and turned off), and installing, restoring or migrating to one
  is refused the same way.

### Fixed

- Settings › Connections, the **Link remote…** button of a project's
  repositories and an empty Remotes section are hidden again. 0.16.0
  showed them, empty, although they need plugin API 1.14, which no
  released DeckPilot provides yet. Remotes already stored are still shown.
- Hints that send you elsewhere name places that exist: plugins are
  turned on in Marketplace › Installed (there is no Settings › Plugins),
  the agent is in Settings › Background Agent, logs and a pending
  migration in Settings › Logs & Diagnostics, and a plugin's settings are
  also in Marketplace › Installed › Configure. Messages from the
  background agent no longer name Settings › Plugins either: a plugin to
  turn on is in Marketplace › Installed, a missing permission in Settings
  › Permissions, and a plugin migration waiting for your consent (or
  declined, with Retry) in Settings › Logs & Diagnostics. The action editor
  says why a plugin's action cannot run in the window's language (for
  example "Wtyczka jest wyłączona (Hello Weather)") instead of the agent's
  English words. In Polish, a place named after a preposition is declined
  ("w Ustawieniach › Agent w tle", not "w Ustawienia › …").
- Project options are offered only while the Projects plugin is on: the
  workflow condition "The active project is", the trigger "Active project
  changed" and its project fields, and in Settings › Variables the Project
  type, the Project scope and "Project role". Without the plugin nothing
  provides a project, so they could never match. A workflow or variable
  that already uses one keeps it, shown, as the step editor already did.
- Workflow editor: undoing the deletion of a node brings it back with its
  connections in one step.
- Windows: uninstalling DeckPilot installed with the setup program (NSIS)
  removes the agent's start-at-login entry of that installation, which was
  left behind and pointed at the deleted agent at every login. An update
  keeps the entry, an entry of another installation (the MSI) is left
  alone, and your data stays. The entry now records the agent's path in
  quotes, so a path with spaces cannot be read as a shorter program.
- Settings › About: "Previous version" names the version DeckPilot ran
  before the last update, also after later restarts. It showed the
  version of the last start, which after an ordinary restart was the
  current version again.

### Verification status

- Terminal sessions are checked by automated tests of the agent (a
  program that asks for input and continues in the same process, hidden
  input, the escape filter, the allowed executables, the audit log) and
  of the Terminals page, on macOS and Linux. They have not yet been tried
  by hand in an installed build.
- The Windows uninstall of the start-at-login entry is checked in CI by
  installing and uninstalling the setup program on a throwaway runner,
  not on a user's computer. Installing Projects from the Marketplace is
  checked against the real agent with the bundled Projects 0.2.0.
- Windows installers and Linux packages are not code-signed: Windows
  SmartScreen warns when an installer starts. The release's *Code
  signing* table lists what each build carries.
- Interactive workflows are checked by automated tests of the core, the
  agent and the app, including the Daily Scrum example, a paused run
  that continues after an agent restart, the limits and expiry, and the
  upgrade to schema 17 from every released database fixture. Pausing
  across a computer restart has not yet been tried by hand.
- Projects 0.2.0 is the signed release, verified with both pinned
  publisher keys when DeckPilot is built. Automated tests run it in the
  real agent at plugin API 1.12 and check that an agent of 1.11 never
  installs it. The repository variables have not yet been tried by hand
  on a Stream Deck, nor the update of an installed 0.1.1 in an installed
  build.

### Development status (not usable in this release)

These parts are in the code but unavailable or hidden in this release:

- **Terminal sessions on Windows**: the agent refuses every start and the
  Terminals page is not offered. On Windows the sessions do not yet work
  reliably (ConPTY), including Ctrl+C.
- **Scripts** (plugin API 1.13), **Git Providers** (plugin API 1.14, with
  Settings › Connections, linking a repository to a remote and importing
  the server of the old GitHub or GitLab plugin) and **Calls** remain
  held: their bundled plugins do not ship, and their settings stay
  hidden.
- **Calls**: a source that tells whether some app records from a
  microphone (Core Audio on macOS, PipeWire on Linux) is in the source
  code, but neither the app nor the agent uses it yet: DeckPilot does not
  watch the microphone. Microsoft Teams can only be detected, not
  controlled (`docs/calls.md`).

## [0.16.0] - 2026-11-27

**Before you upgrade.** Upgrading to 0.16.0 migrates the local database
(configuration schema 13 to 16, plugin store schema 6 to 7). An encrypted
backup of each is written first: `backups/deckpilot-schema13-*.db` next
to the configuration database and `.backups/plugins-schema6-*.db` next to
the plugin store (`plugins.db`). Downgrading to 0.15.0 requires restoring
a compatible backup, by hand, of both files: a 0.15.0 agent does not open
the upgraded configuration and leaves it unchanged, and with only the
configuration restored it runs without plugins. Changes made after the
upgrade are not in the backups. Profiles,
actions, workflows and plugins are kept by the upgrade; nothing is reset
(`docs/compatibility.md`).

### Added

- Projects: a project can list several repositories. The project editor
  has a Repositories section: add a repository by choosing its folder in
  the system's folder dialog (its key and name are proposed from the
  folder name), then rename, describe, reorder, choose another folder,
  mark the default or remove it. Marking a default repository also points
  the `repository` role at it. Each repository has a key (`cms`, unique
  in the project), a name, a description and a folder that is bound on
  each computer and never exported. A removal asks first and lists what
  else uses the folder; removing a repository never removes its folder
  binding, and a missing folder is marked "Folder not found", never
  removed. An existing project with a `repository` role gets that one as
  its repository `main`; its roles, resources and folder bindings are not
  changed. The resource role pairs move into a collapsed advanced part. An
  export carries the repositories (format 5) only when a project has more
  than one. The repository variables
  (`{{ projects.current.repositories.cms.path }}`) come with the Projects
  plugin 0.2.0, in a later release (see "Development status").
- Action Library: **gesture presets**, one entry that puts several actions
  on the gestures of a key at once. *Brightness Control* (Device) dims by
  10% on a single press, sets 100% on a double click and 50% on a long
  press. Dropped on a key it creates ordinary actions and gesture bindings
  in one undo step, keeping an occupied key's look and its other gestures,
  or nothing when the key cannot take it. A key that acts on its press at
  once is never switched to gestures by a preset: switch it in the
  Inspector first. Dropped on one gesture card, only that gesture changes.
  Every gesture stays editable on its own; nothing of the preset is
  stored.
- System actions: an Open key shows what it opens: the document icon for
  a file and the open folder for a folder, on the Canvas, in previews and
  on the Stream Deck. A target that cannot be told (a variable, an
  application, a network path) or is missing shows the document icon. A
  key's own icon or image, and an icon chosen for the action, always win.
  The target is looked at by its file metadata only, never opened or run.
- Settings › Profiles › a profile: "Saved actions" lists the profile's
  saved actions with how many places use each, and can show only the
  unused ones. Each can be opened in the action editor; an unused one can
  be deleted from its row after a confirmation. Nothing is deleted by
  itself.
- The configuration app restarts the background agent it started when
  the agent ends unexpectedly: at most 3 times in 10 minutes, after 1, 5
  and then 30 seconds. After that, Settings shows "DeckPilot agent
  stopped" with a Restart button. The app never restarts the agent after
  a Quit or a stop you asked for, and never restarts an agent it did not
  start (such as one started at login): it reconnects to that one, as
  before. A restarted agent starts locked and is unlocked only while the
  app is unlocked.
- Windows and Linux: starting DeckPilot while it is already open brings
  the open window to the front (or the password prompt, when the
  configuration is locked) instead of starting a second app. A second
  start during startup is ignored, so a double click opens one window. On
  macOS the system already keeps one app.
- When a Stream Deck is plugged in but cannot be used, the app shows a
  one-time guide. On Linux, when DeckPilot may not open the device, it
  gives the udev fix for your package: replug, reinstall the `.deb` or
  `.rpm`, or, for the AppImage, the commands to install the rule. When the
  USB bus lists the device without its HID interface, it suggests
  replugging, avoiding the hub or power-cycling it, with a link to the
  troubleshooting page. The app only shows commands to copy; it never runs
  them and never asks for administrator rights.
- Tray fallback: the background agent tells the app whether its tray icon
  is shown (IPC protocol 22). On Linux it checks the session bus for a
  StatusNotifier host and for its own icon there. When there is none (for
  example GNOME without an AppIndicator extension), or the icon could not
  be created, Settings › Background Agent and Settings › Devices say so,
  explain that the agent keeps running, and offer **Stop background
  agent**, since the tray's Quit is missing; the app also shows one
  notification per agent run when it opens. DeckPilot does not install or
  enable any desktop extension.
- Diagnostics: `deckpilot-agent diagnose [--json]`, a read-only report for
  support: versions, the installation, whether the agent runs, the udev
  rule on Linux, and the Elgato devices the system sees. On Linux it says
  when a Stream Deck's USB device is present but its HID interface is
  missing (for example behind a monitor's hub) or when the device cannot
  be opened. It starts and changes nothing, opens no device on Linux and
  works while the configuration is locked. Serial numbers become
  pseudonyms, and the home folder, user and computer names (on Windows
  also a domain, an 8.3 short name, a network share and a OneDrive
  organisation) are replaced. The JSON report is versioned (schema 1).
- Settings › Logs & Diagnostics › Export diagnostics… saves a support
  bundle: the diagnostics report and the end of the recent agent and
  update logs, in one file. Tokens, passwords and other secret values,
  serial numbers (as pseudonyms), the home directory, user and computer
  names (on Windows also a domain, an 8.3 short name, a network share and
  a OneDrive organisation), e-mail and IP addresses and private server
  names are removed. The app shows everything the file contains before
  you choose where to save it, and uploads nothing. The same bundle is
  printed by `deckpilot-agent diagnose --bundle`.
- Plugin API 1.10 and 1.11 for plugin authors:
  `contributes.gesturePresets` declares presets over a plugin's own
  actions (they grant nothing; each action keeps its permissions), and
  `contributes.actions[].contexts` declares where each action makes sense
  (key, gesture, display, sequence, workflow), with `Action::contexts` in
  the SDK. Contexts are advisory: a use elsewhere is reported and still
  runs.

### Changed

- Devices: the device list and the tray's Connected Devices say why a
  Stream Deck is not usable instead of showing it disconnected: no
  permission (on Linux, usually the udev rule), in use by another program,
  on USB without its HID interface (Linux; often a hub or monitor dock),
  not supported, communication error, reconnecting, or unknown while
  devices cannot be listed. A device that is present is never shown as
  disconnected. IPC protocol 21; an older app sees the list it always did.
- Devices: a Stream Deck that is listed but cannot be opened, or that
  disconnects soon after it connects, is no longer retried every 2 s.
  Each failure in a row doubles the wait, from 2 s up to 60 s, with some
  jitter, and a connection that lasts 30 s ends the streak. A device that
  keeps dropping (3 short connections within 5 minutes) gets its
  brightness and key images only once a connection has lasted 10 s, and
  its key presses are ignored until then. Refresh devices and replugging
  still try at once. DeckPilot never resets or re-binds a USB device, and
  a reconnect restores the page, layout, key images and brightness, never
  actions.
- System actions: the Action Library offers one Open for files and
  folders (Choose file… or Choose folder…); Open folder is no longer
  offered for new keys, actions or workflow steps. Saved Open folder
  actions keep running unchanged with their folder icon; nothing is
  rewritten.
- Device Editor: a label picked on the Canvas is nudged with the arrow
  keys (1 unit, 5 with Shift), as on the Inspector's label stage. Escape
  or a click on the key lets go of the label.
- Agent output: when the configuration app starts the agent, the agent's
  own output (messages before logging starts, a crash summary, messages
  from system libraries) goes to `logs/output.log` in the data folder
  instead of being discarded. It is private to your user and bounded to
  about 2 MiB (`output.log` and one previous `output.1.log`); ordinary log
  records stay in the daily log files. An agent started at login or from
  a terminal is unchanged.

### Fixed

- Agent: a failure inside the background agent no longer leaves a menu
  bar or tray icon whose menu does nothing. The agent writes the failure
  to its log, closes its connection point, lets a next agent start, and
  ends with a non-zero exit code. The same applies without a tray
  (`--headless`).
- Linux: the `.deb` and `.rpm` reload udev's rules when they are
  installed or removed, and after an install apply the Stream Deck rule
  to an Elgato device that is already plugged in, so it works without
  unplugging it. Only devices with Elgato's USB vendor ID are touched;
  without a running udev (containers, image builds) nothing is done and
  the installation never fails because of it. The rule file no longer
  tells `.deb` and `.rpm` users to copy it by hand. Uninstalling keeps
  your configuration and the login item, as before.

### Verification status

- Checked automatically in CI: installing, reinstalling, removing and
  purging the Linux `.deb` (Ubuntu 24.04) and `.rpm` (Fedora) with the
  udev reload, no leftover package files and the user's data untouched;
  and upgrading an installed 0.15.0 `.deb` and AppImage to this version
  with the profiles, active profile, project and update mode kept, the
  migration and its backup checked, and the 0.15.0 agent refusing the
  upgraded data without changing it. Compatibility between a 0.15.0 app
  or agent and this version is tested in both directions.
- The device states, the reconnect backoff, the agent restart and the
  tray fallback are verified with simulated devices and in CI only, not
  yet on a physical Stream Deck or desktop session. The upgrade of the
  `.rpm`, the Windows installers and the macOS in-app update from 0.15.0
  are not tested automatically.

### Development status (not usable in this release)

These parts are in the code but inert until their bundled plugins ship,
and this release provides plugin API 1.11. Settings › Connections and a
repository's Remotes with its **Link remote…** button are already shown
but stay empty: no bundled plugin connects to servers yet. Nothing else
below is visible:

- **Projects plugin 0.2.0** (plugin API 1.12): repository variables
  (`projects.current.repository`, `projects.current.repositories`), read
  member by member; a folder path, an id or a remote URL is never shown
  on a key.
- **Scripts** (plugin API 1.13): script storage (schema 16) and export
  (format 6, imported scripts always arrive untrusted with no
  permissions), a Scripts page with an editor and a review of scripts
  from elsewhere, per-script permissions for files, folders, programs and
  shells, and a "Run …" entry in the Action Library. Container runtimes
  (Docker, Podman and the like) can never be granted in this version.
- **Git Providers** (plugin API 1.14): Settings › Connections for
  GitHub.com, GitHub Enterprise Server, GitLab.com and self-managed
  GitLab, with tokens kept in the encrypted plugin store (schema 7) and
  injected only into requests to their own server; linking a project
  repository to a repository on a connection; importing the server and,
  only if you choose, the token of the old GitHub or GitLab plugin.
- **Calls**: managed Calls layouts per device model (schema 15), the call
  state engine, "Back to work" sessions, a per-device overlay setting,
  and the Settings › Devices › Calls section with a preview of the call
  pages on the device. A locked device never shows a call. Microsoft
  Teams can only be detected, not controlled: Microsoft retired its device API
  on 2026-06-30, so answering, rejecting, muting or ending a Teams call is
  not supported (`docs/calls.md`).

## [0.15.0] - 2026-11-24

### Added

- Marketplace: a sidebar with search, Discover, Installed, Updates,
  Categories and collections; plugin pages with screenshots, highlights,
  what's new, version history, publisher and trust; install, update and
  failure states. An empty collection names the categories that would
  fill it and offers "Browse all categories"; nothing is made up to fill
  it.
- Marketplace: Discover and plugin pages can show the registry's signed
  storefront (banners, editorial sections, listings and verified media).
  The registry does not publish one yet, so Discover is built from the
  catalog alone; text, links and images of a storefront are shown inertly
  (no HTML, https links only, images checked by their hash).
- Device Editor: the key labels editor. The Inspector lists a key's labels
  (up to 8) with their text (and variables, through the same picker as
  the title), position, size, colour, background, opacity and layer, and
  can add, duplicate, reorder, hide and remove them. On the Canvas a
  selected key outlines its labels; a label can be dragged to another
  place and edited in place with a double click. Labels on a double
  click or long press are kept and marked as not drawn (a key shows the
  labels of its press).
- Device Editor: a key's or gesture's saved action is managed from its
  card in the Inspector: Edit opens the Action Library's editor, which says
  when the action is shared and changes every place, and Usages lists where
  it is used. An edit that would leave a shared action without a required
  setting asks first and says how many places stop running. The separate
  Action Library page and its rail entry are gone.
- Device Editor: dropping an action type whose required settings have no
  defaults (the app of Open Application, say) places a draft: its own
  action per key or gesture, marked on the Canvas and its gesture card as
  needing configuration, with the missing settings marked next to them.
  It does not run until it is configured. Draft steps and workflow nodes
  are marked the same way and do not keep a workflow from being saved.
- Device Editor: an assigned action whose plugin is missing, disabled,
  incompatible, failed verification, was revoked, is busy or waits for a
  permission says why on its gesture card, in words, with the recovery the
  reason calls for (install, enable or update the plugin, review
  permissions, turn on the module), Replace action and Remove assignment.
  Nothing is installed, enabled or granted from the Inspector itself.
- Plugin actions that only wait for an optional permission show Grant in
  the Action Library: it opens the permission dialog with exactly the
  missing permissions, and grants only what is checked.
- The library follows the action types' declared contexts: step-only
  actions (Wait, Delay) are not offered for keys, display-only ones are
  listed apart, and a saved key or gesture whose action does not work
  there is kept, marked with the reason and offered a change (wrap it in a
  Multi Action, or move it into a workflow) that is applied only after
  confirmation.
- Escape clears the Device Editor's selection (after closing a menu,
  cancelling a drag or leaving a text field first); the deselect button is
  gone.
- Folders: **Exit after action completes**, a switch of its own in the
  folder key's Inspector next to Automatic exit. The folder is left once
  what its key started is over (an action, a plugin's action, a workflow or
  Multi Action as a whole, all of several runs), whether it succeeded,
  failed or was cancelled; a run that cannot start keeps the device in the
  folder. It is the folder's existing `autoReturn`, which used to close the
  folder when the key was pressed: folders that had it keep it, with the
  new timing; it stays off for every other folder. No schema change.
- Folders: the protected Back key shows the Automatic exit countdown in
  whole seconds under its icon, redrawn once a second (only that key), with
  a pause mark while a run started from the folder is going on. The
  device, the simulated MK.2 and the editor's Canvas in a live preview draw
  the same face (the live preview's navigation gains the optional
  `folderCountdown`; protocol 17 unchanged).
- Device Editor: the key's title field has a picker of the variables a key
  can show, which inserts `{{ reference }}` at the cursor, and shows under
  the field what the key shows as the agent resolves it (cut to 32
  characters as on the key, with each `-` that stands for a variable
  marked and why it has no value). The title itself is not changed. The
  Canvas summaries show the agent's answers instead of replacing
  `{profile}`, `{project.key}` and `{project.name}` themselves.

### Changed

- Plugin permissions are granted and revoked in Settings › Permissions;
  a plugin's page in the Marketplace shows them read-only, with a link
  there. Plugin diagnostics and module migrations are in Settings › Logs &
  Diagnostics; the experimental Settings › Plugins page is gone.
- The Inspector shows the selected key's preview in a fixed column beside
  the settings, which scroll on their own; the actions of a key are
  gesture cards.
- The Action Library always lists every action type; entries that do not
  fit the selected control are disabled with the reason (the "Compatible
  only" switch is gone).
- A dial's or strip's choices list only the saved actions that control
  already runs.
- The main window starts in the Device Editor; the Dashboard is gone (a
  session that was on it opens the Device Editor). Pages that plugins and
  modules add stay in the rail as before.
- The toolbar shows Device › Profile › Layout as one trail. The device menu
  lists the connected devices first, then the known devices that are not
  connected (by serial) and the models without a device; the layout menu
  lists only the layouts of the profile being edited that fit the device,
  a new layout and the way to the Layout Manager.
- The Layout Manager moved from the rail to Settings › Layouts. It
  duplicates, renames, sets defaults, deletes and assigns layouts to
  profiles, and can be filtered to one profile; "Manage layouts…" in the
  Device Editor's layout menu and in Settings › Profiles opens it there. An
  old link to the Layouts page opens the settings page.
- Settings › Profiles lists every profile in one table and shows a
  profile's details in a view of its own; opening a profile neither
  activates it nor changes what a device shows.
- The settings pages share one layout (title, sections, rows). Language
  names each language in that language and applies at once. Modules lists
  only DeckPilot's built-in modules, with a link to the Marketplace for
  plugins.
- Notifications show their time beside the title.
- Folders: Automatic exit pauses while a run started from the folder is
  going on and resumes with the time that was left; the time a run takes
  is not counted. Only the folder shown counts down: a folder around it
  keeps its remaining time until the device returns to it.
- Folder Inspector: Automatic exit is one compact row, "Automatic exit
  after [10] seconds", with the time edited inline (stored with Enter or
  when the field is left; Escape restores it).
- A key whose plugin is missing, disabled, incompatible, waiting for a
  permission or briefly away keeps its assignment, title, icon and look,
  and shows a compact face: a plug icon with the key's title and colours,
  no warning text. A key whose other gesture still works keeps its normal
  look. The device, the simulated device and the editor's previews draw
  the same face, and the key comes back as it was once the plugin can run
  the action again.
- Mixing versions: 0.15 keeps IPC protocol 17, the database, the plugin
  store and the export format of 0.14, so a 0.14 app and a 0.15 agent (or
  the other way round) work together. Until the previous agent has
  restarted after the update, folders with Exit after action completes
  still close when their key is pressed, Automatic exit does not pause
  during a run, the Back key shows no countdown and keys whose plugin is
  missing keep their earlier warning face.
- Going back to 0.14 or earlier keeps the configuration readable (no
  database, plugin store or export format change, and an export made by
  0.15 imports there as before). There, folders with Exit after action
  completes close again as soon as their key is pressed, Automatic exit
  counts down during a run, and the Back key shows no countdown; the
  Dashboard, the Action Library page and Settings › Plugins are back
  where they were.

### Fixed

- Marketplace: an install or update that failed and was done later
  (another window, a retry elsewhere) no longer shows its old error and
  Retry again after the plugin is uninstalled.
- The workflow node catalog cut descriptions and unavailable reasons to
  one line; they now wrap to two lines and show in full in the tooltip.
  Marketplace tiles show their whole summary on hover.
- Saved actions that read alike in the workflow node catalog say which one
  is still a draft ("not set up yet"); Random action and Multi Action
  Switch are under "Multi Actions".
- The file and folder pickers of Open and Open folder say when the bound
  file or folder was moved or deleted, as the application picker does for
  an application that is no longer installed.
- The editor's previews of keys stored with the old action ids of
  built-ins that moved to a plugin (`projects.next`, `git.status`, …)
  showed them as unavailable even while the plugin served them. They now
  follow the plugin, as the agent does.
- Settings › Resources called an application chosen with the application
  or browser picker "missing", because it is stored by its bundle id,
  desktop-file id or App Paths name rather than a path, and never checked a
  file chosen with the file picker. Applications are now checked the way
  Open Application finds them, and a chosen file that was moved or deleted
  shows as missing.
- Close Application also compares a process's start time before it signals
  or waits for it, so a new process that was given the same process id is
  never taken for the one it matched.

## [0.14.0] - 2026-11-24

### Added

- Key titles can show variables: `{{ projects.current.key }}`,
  `{{ shared.team.name }}` or `{{ system.profile.current.name }}`, alone,
  several at once or mixed with text. The device and the editor's preview
  show the same text, and keys update when the project, the profile or a
  value changes. Sensitive variables and credentials never show on a key;
  a value that is not available shows `-`. `{profile}`, `{project.key}` and
  `{project.name}` keep working, and saved titles are not changed. A title
  with variables may be up to 160 characters long; the key shows at most 32.
  DeckPilot 0.13 and earlier open layouts with such a title but refuse to
  save them, and to duplicate an action whose label is such a title, until
  the title is shortened to 32 characters.
- Close Application: a key, a gesture or a workflow you start can quit an
  application. It asks the application to quit, as its Quit command does,
  so it can ask you to save; with "Force quit if it does not close" on,
  what still runs after 5 seconds is ended. Every instance you run of
  exactly that application is closed, never another user's programs, the
  system's or DeckPilot itself, and never from a schedule or an event.
  A run that is cancelled or runs out of time while the application has
  time to quit never forces it, and DeckPilot running as root or as an
  administrator (elevated) closes nothing.
- Importing a configuration lists its Close Application actions, marks
  those that force-quit, and imports each one unbound (it closes nothing)
  unless you allow it in the import review.
- Open Application, Open, Website and Close Application offer the
  applications installed on this computer and the system's file picker in
  the inspector and the Action Library, instead of a typed resource key. A
  choice is kept on this computer only, marked as such, and never
  exported; DeckPilot stores the application's stable identifier (its
  bundle id, App Paths name or desktop entry) where it has one.
- An Open Application key can quit its application on a long press: one
  choice in the inspector binds Close Application to the key's long press.
- Website can open a page in a browser you choose instead of the default
  one, and adds `https://` to an address written without it. "Open with"
  lists the browsers installed on this computer with their icons, the
  system's default first; when the chosen browser is uninstalled, the page
  opens in the default browser and the result says so.
- The application pickers show the installed applications with their own
  icons, and "Another application…" opens the system's file dialog limited
  to applications. Open and Open folder choose files and folders with the
  system's dialogs. Resource keys and project roles moved to an Advanced
  mode of each field; saved actions that use them open in it unchanged.
- Open opens a chosen file, folder or application by itself; a file
  inside a folder is now optional.
- Keys can carry up to 8 labels besides their title: short texts at the top,
  centre, bottom or a corner, along an edge (a ribbon over the icon) or
  anywhere on the key, each with its own size, colour, background and layer,
  and with variables like titles. Labels are drawn the same on the device
  and in the editor at every key size, with a readable background over
  pictures by default; keys without labels look exactly as before. Exports
  that contain labels need this version to import. (The editor for labels
  follows.)

### Changed

- Linux: an application bound by its desktop entry starts from the entry's
  own command line, so `gtk-launch` is no longer needed, and it can open a
  file or a page.
- Open URL is now called Website, Open file is Open, and Open
  application is Open Application; their saved actions keep working
  unchanged.
- Website refuses addresses with a user name or password
  (`https://user:pass@…`) or with a backslash, which earlier versions
  opened. Saved mail addresses (`mailto:`) still open.
- Linux: a desktop entry with `Terminal=true` is no longer opened by Open
  Application (earlier versions started it with `gtk-launch`, which opens
  it in a terminal). Bind the program itself, or your terminal with the
  program as its argument.
- Windows: pages, files and folders open through `rundll32.exe` and
  `explorer.exe` by their full path in the Windows folder.
- **Behaviour change: while the Workflows plugin is disabled, keys and
  gestures bound to a graph workflow no longer run it.** Disabled plugins
  preserve bindings without executing them: the keys are kept, show
  "Workflows off", and the app's status bar says why a press did nothing.
  Turning the plugin on again restores them. Multi Actions are part of
  DeckPilot itself and keep running with the plugin off; workflows started
  from the app or by their schedules are not affected.
- Deleting a workflow that is in use now asks first and lists every place
  that uses it: keys and gestures, Sub-workflow and Loop nodes of other
  workflows, Random Action and Multi Action Switch entries, and the Work
  Session start and verification workflows. The keys are kept and show
  "Workflow missing" unless you also choose to clear them; a Work Session
  setting is cleared only when you tick it, otherwise the workflow is not
  deleted; other workflows and actions are never changed. If something
  started using the workflow while the dialog was open, the delete stops
  and shows the updated list.
- A key whose workflow was deleted now shows "Workflow missing" instead of
  "Not in this profile", which is kept for a workflow of another profile
  that shares the layout.
- A key or gesture whose workflow did not start (missing, another
  profile's, invalid, needing input values, already running, or too many
  running) now says so in the app's status bar, once per key, instead of
  only in the agent's log. A Multi Action Switch set to advance on
  failure no longer skips a state whose workflow is only temporarily
  unavailable (already running, too many running, or the Workflows plugin
  off); it still moves past one that is missing, invalid or needs
  configuration or input values.
- Saving a layout refuses a new key that starts another profile's or a
  deleted workflow, a workflow that needs input values, or a graph
  workflow while the Workflows plugin is off. Keys saved like that before
  are kept and reported, and moving or duplicating them is not new.
- Built-in actions now declare where they make sense; nothing changes yet
  for existing setups. Each built-in says whether it belongs on a key, on
  a double click or long press, on a key's live display, in a Multi Action
  or in a workflow. Saving a layout or workflow reports a use elsewhere
  without refusing it, and such a use still runs, with a warning in the
  agent's log. Wait is deprecated in favour of Delay and is no longer
  offered for new actions; saved Waits keep working unchanged.
- Mixing versions: the 0.14 app and background agent speak IPC protocol 17
  (variables in key titles and key labels). Until the previous agent has
  restarted after the update, the editor shows key titles as typed and
  lists no variables for them, and the device draws no labels; everything
  else works as before. A 0.13 or older app connected to a 0.14 agent
  works as before, and the device still shows resolved titles.
- Going back to 0.13 or earlier keeps the configuration readable (no
  database or plugin store change). There, keys show no labels and saving
  a layout drops them, an export with labels cannot be imported, a title
  with variables longer than 32 characters cannot be saved until it is
  shortened, an action saved as "Needs configuration" (and a Multi Action
  step or graph workflow using one) cannot be edited until it is
  completed, and Close Application actions, which those versions do not
  know, are kept as unavailable and never run. Workflow references, the guarded delete and
  the new key messages change no saved data.

### Fixed

- A workflow used only by another workflow's Sub-workflow or Loop node, a
  Random Action or Multi Action Switch, or the Work Session settings, could
  be deleted without any warning, which broke what used it. Every kind of
  use now counts.
- An action that needs a value, such as Open application, can now be put
  on a key or gesture, into a Multi Action or into a workflow before you
  fill it in. Until then it is saved as "Needs configuration" and is never
  run: a press, a step or a workflow that reaches it is refused before
  anything happens, and says which settings are missing. A wrong value is
  still refused when saving. Nothing changes for configured actions.
- The plugin store could fail to open ("PRAGMA key requires a key") when
  the agent or the app opened it at the same moment as another encrypted
  database, right after starting; such a connection also could not make
  the backup taken before a plugin store upgrade. It now waits for the
  encryption to be ready and otherwise refuses before reading or writing
  anything.

## [0.13.0] - 2026-11-22

### Added

- Support for a signed Marketplace storefront: the agent can fetch,
  verify and cache the editorial pages a plugin registry publishes
  (featured plugins, collections, banners and plugin listings with their
  icons and artwork), each signed and checked like the registry's
  catalog, and offline from the cache. **No storefront is published in
  the official registry yet, so nothing changes in the Marketplace for
  now**; the editorial Discover page comes in a later release. A
  storefront that is missing or fails its checks never affects the
  catalog, plugin installs or updates.

### Fixed

- Windows and Linux: the main window's close button closes the window
  again (since 0.10.0 it did nothing). With unsaved layout edits it still
  asks first. The agent keeps running in the tray as before; macOS is
  unchanged (closing hides the window to the menu bar).
- Configuration export no longer overwrites or deletes an unrelated file
  next to the chosen destination (one named like `backup.deckpilot.tmp`).
  The export is staged in a new file of its own, created exclusively in
  the destination's folder, and then replaces the destination in one step;
  a failed export leaves the previous file and every other file as they
  were, and simultaneous exports no longer interfere with each other.
- Configuration import: after an import fails before anything is written
  (for example because the configuration was locked), **Import** on the
  same review screen tries again; the file no longer has to be opened and
  decrypted again. An import is applied at most once, however often
  **Import** is clicked. When a review can no longer be imported, the
  window goes back to the password step instead of offering an **Import**
  button that cannot work, and an import that was saved but whose module
  settings could not be reloaded says so instead of reporting a failure.
- A request from the app is no longer lost, or answered with a
  "malformed message" error, when it reaches the agent in pieces while
  the agent is sending the app status updates, plugin events or the live
  preview. It now always gets its own answer.

## [0.12.0] - 2026-11-22

### Changed

- The nine official plugins (Docker, Git, GitHub, GitLab, Jira,
  Notifications, Projects, Workflows and Workspace) now come from their own,
  independently signed releases in the DeckPilot plugins repository: every
  copy bundled with the app is a published release signed by **both**
  DeckPilot publisher keys, checked when the app is built and again by the
  pins compiled into the app.
- The bundled plugins are updated to these releases (GitHub 0.2.1; GitLab,
  Jira and Notifications 0.1.2; Docker, Git, Projects, Workflows and
  Workspace 0.1.1). Installed copies are replaced by the new version when
  the app starts, including copies of Git, Docker and Projects whose move
  from the built-in still waits for your consent; settings, credentials,
  granted permissions and key bindings stay as they are. Their
  permissions are unchanged, so no new consent is requested, and keys
  that were waiting for your consent still wait for the same consent.
  Plugin API stays 1.9.

### Added

- GitHub, GitLab, Jira and Notifications are also available from the
  Marketplace, as the same two-key-signed official releases.

### Security

- The privileged plugins (Docker, Git, Projects, Workflows and Workspace,
  which run processes or reach into projects, files or the app's views)
  remain bundled-only: they are accepted only as the copies shipped with
  the app, never from the Marketplace, and only with exactly the
  permissions an independent security review approved.

### Fixed

- Installing first-party community plugins (Memory, Pomodoro, Markets,
  Break Reminder, Air Quality) from the Marketplace failed in 0.11.0: the
  DeckPilot publisher signatures meant for the nine official plugins were
  required of every `deckpilot.*` plugin. They are required again only of
  the official plugins (Docker, Git, GitHub, GitLab, Jira, Notifications,
  Projects, Workflows, Workspace); community plugins are checked as in
  0.10.0 (the signed registry, its authorization of the `deckpilot`
  publisher, the package's digest) and never get the privileges reserved
  for the official ones. When the Marketplace cannot plan an install, it
  now says why in a dialog instead of seeming to do nothing. A community
  plugin that 0.11.0 stopped (quarantined) is released at the next
  registry refresh but stays turned off: turn it on again on the Plugins
  page (Marketplace › Installed).

## [0.11.0] - 2026-11-21

### Security

- Official plugins come only from DeckPilot. An official plugin
  (`deckpilot.*`) that the Marketplace offers is installed or updated only
  as a DeckPilot release signed by **both** production publisher keys
  built into the app (key ids `BDCDC80985EB60B5` and `8C3C4E42700FA702`,
  threshold 2), on top of the registry's own signatures. A release signed
  by only one key, by an unknown or revoked key, or delivered with a
  missing or altered signature is refused. A valid signature grants no
  permission: the plugin still asks for its permissions as before.
- Rollback protection for official plugins: DeckPilot never installs an
  older official release than one it has already verified or shipped
  with the app, and the same version only with the same files. Revoked
  releases are refused at install, enable, every run and rollback, and an
  installed copy that is revoked or cannot be verified is set aside with
  the reason shown. Verifications are recorded in a tamper-evident audit
  log.
- The privileged gate stays closed. Official plugins that run processes
  or reach into projects, files or the app's own views (Docker, Git,
  Projects, Workflows and Workspace) are accepted only as the copies
  bundled with the app, never from the Marketplace, whatever their
  signature.

### Changed

- The nine bundled plugins are unchanged: the same versions and the same
  files as in 0.10.0, still built from this repository and trusted by the
  pins compiled into the app. The plugin API stays 1.9. Nothing has been
  published with the new publisher keys yet; this release is what brings
  them to installations.

## [0.10.0] - 2026-11-21

### Added

- Live preview on the device: while the Device Editor shows a layout of
  the active profile, the selected device shows **and runs** the unsaved
  draft (titles, icons, colours, text appearance, gestures, action
  parameters, folders, pages), drawn by the same renderer as the Canvas;
  nothing is saved until Save, and other devices on the same layout keep
  the saved one. Navigation follows both ways: a double-click on a folder,
  Back, a page or a layout key moves the device (never running anything),
  and the device's own folder keys, protected Back, page keys, layout
  switches, Back to previous layout and Auto Exit move the editor. Save
  keeps the device where it is without redrawing it; Revert and Undo go to
  the nearest page that is still there. Closing the editor, the window or
  the app, or the app crashing, leaves the device on the saved
  configuration; after an agent restart the draft is sent again. Leaving
  the Device Editor, closing the window and quitting ask first over
  unsaved changes. IPC protocol 16 (capability `livePreview`); with an
  older agent the editor says that changes reach the device when saved.

- One key header and title editor for every key with a display (actions,
  Multi Actions, plugin actions, layout navigation and folder keys; the
  folder's protected Back key stays without one): at the top of the
  Inspector the key's live preview (the image the Canvas shows; clicking
  it opens the icon menu, never runs the key), its visible title (for a
  folder key apart from the folder's name) and background. The **T▾**
  button next to the title opens the title appearance popover: Show title,
  Top / Middle / Bottom, Reset, font, size in px, bold / italic /
  underline, text colour and the text layout (wrap, single line, auto fit,
  marquee). Every change shows on the Canvas at once and is an undo step;
  opening it changes nothing; Reset clears the overrides and never writes
  the device's defaults. The icon menu chooses from the profile's icon
  library, imports a PNG or JPEG file, pastes one from the clipboard (the
  WebView's clipboard; other formats are refused with a message) and
  removes the key's own icon. New optional appearance fields `fontFamily`
  (only fonts built into the renderer: Inter), `bold` (Inter SemiBold),
  `italic` (a 10° slant measured with its overhang) and `underline` (the
  font's underline), drawn by the renderer for the device and the preview
  alike; layouts without them look exactly as before
  (`docs/key-text.md`, "Title appearance").
- Plugin API 1.8: an action's `title` suggests a default title, says the
  title is dynamic, suggests a position and lists the parts of the look
  the editor offers; a title the user wrote now beats a plugin's dynamic
  title (`docs/marketplace/sdk/manifest.md`, "Titles").

- Restoring DeckPilot's own plugins (IPC protocol 15, capability and
  plugin runtime feature `restoreBundled`): Settings › Plugins › Installed
  lists the bundled plugins you uninstalled under *Removed DeckPilot
  plugins*, each with **Restore**, which installs the copy that comes with
  DeckPilot again (checked against the pins compiled into the agent, and
  the app's code seal on macOS, before anything changes), clears your
  earlier removal and brings back the settings and credentials you kept;
  a module that moved to the plugin runs on it again. A broken bundled
  plugin gets **Reinstall**, which replaces its files with that copy and
  keeps its settings, credentials and permission choices. The refusal of a
  plan that needs a removed bundled plugin now names this action. Older
  apps and agents are unaffected.

- A protected system Back key in folders: on every page inside a folder
  the first key with a display (key 0, top left) is DeckPilot's own Back,
  drawn and run by the agent (also with every plugin disabled) with one
  core vector icon (`crates/deckpilot-render/assets/icons/folder-back.svg`,
  no title), returning exactly one folder level. Nothing can be bound,
  moved, dropped, pasted or cleared there, in the editor and when a layout
  is saved; it is left out of multi-selection operations, and its menu
  offers only *Go back* and *Test*. Models whose keys have no display keep
  the host's navigation (`docs/data-model.md`, "The protected Back key").
- Auto Exit for folders (`autoExit`, 1–3600 s, off by default), set in the
  Inspector of the key that opens the folder: the agent leaves the folder
  one level up that long after a device entered it, also with the app
  closed. Moving within the folder does not restart it; leaving, another
  layout or profile, locking and disconnecting cancel it; every device
  counts on its own; nothing is stored.
- Database schema 11: migration 11 marks existing folders `reserved` when
  their first key is free or already goes back, and `legacy` (Back stays on
  the first free key, nothing moves, a migration note says how to change
  it) when it runs something else. "Move Back to the first key" in the
  editor moves that action to the first free key. Encrypted backup first,
  no binding lost; imports of older exports get the same rule.

- The Device Editor's interactive preview, backend half
  (`docs/editor-navigation-and-simulation.md`). Action types may declare
  `editorNavigation` (`folder.open`, `folder.back`, `page.next`,
  `page.previous`, `layout.switch`, `layout.back`, with the parameter that
  holds the target): the deck's *Next page*, *Previous page*, *Switch
  layout* and *Back to previous layout* do, and plugins may in their
  manifest (plugin API 1.7), as data only that the editor maps to its own
  navigation without calling the plugin. Preview faces say what pressing a
  key does to the view, the automatic Back key of a folder page included.
- Simulated presses (IPC protocol 14, capability `simulateInput`): the app
  can press a key of a connected device (single, double or long) through
  the agent's own gesture engine and dispatch, with the key's timings, on a
  lane separate from the device's physical keys and without writing
  anything to the device but the key images the action changes. Refused
  while locked and unless the device shows the profile, layout and page
  the app shows. It is not a user-initiated run (plugin dialogs and
  `url.open` stay refused), and a press that may change something outside
  DeckPilot (a command, a Docker change, an HTTP request other than GET, a
  plugin action that modifies, a workflow with such a step) runs only after
  the user confirmed it; the computer's settings and plugin permissions
  still apply. New Tauri command `simulate_press`.

- Plugin localization (plugin API 1.6, IPC protocol 13): a plugin package
  may carry translations as `locales/<tag>.json` (declared in the
  manifest's new `locales`, with `defaultLocale`), signed and pinned with
  the package's other files and checked at install (JSON objects of plain
  strings, at most 64 KiB and 32 files, no markup). Manifest texts may name
  keys as `"t:key.path"`; they are shown in the app's language with a fixed
  fallback (tag, its language, the plugin's default, English, then a label
  from the key), and plugin dialogs may use keys too. The Rust SDK has
  `Context::locale` and `Context::t` (with interpolation and plurals) and
  `MockHost::localized` (`docs/marketplace/sdk/localization.md`). A plugin
  reaches only its own translations.
- The agent follows the app's language: the app sends it with the new
  `setLocale` request (protocol 13, capability `locale`); the texts the
  agent draws on keys (*Back*, *Folder*, *Unavailable*, the default names
  of the deck actions such as *Next page*) and the tray menu are in English
  or Polish, and only the keys showing such texts are redrawn when the
  language changes; titles the user wrote never change. Plugin names,
  actions and settings update live. An app or agent of protocol 12 keeps
  working in English.

- Plugin dialogs (plugin API 1.5): a plugin with the new `dialogs`
  permission (medium tier) can ask DeckPilot to show a standard
  confirmation, alert, form or selection dialog and gets the user's answer,
  checked by the agent against the request. Dialogs open only in an action
  the user started, show the plugin's name, never DeckPilot's lock or shield
  icons, always have Cancel, and have no secret fields. At most one per
  plugin is open and six are shown a minute; disabling, updating or
  uninstalling the plugin closes its dialog. The Rust SDK has
  `Context::dialog` (`docs/marketplace/sdk/dialogs.md`).

- Text modes for key titles: in the device editor's Inspector, a key's
  Text appearance chooses **Wrap** (word boundaries, explicit line breaks,
  a maximum number of lines ending with “…”), **Single line** (cut with
  “…” or clipped, never smaller), **Auto fit** (shrinks only as needed, down
  to a minimum, on one or several lines; says when it does not fit even
  then) or **Marquee** (scrolls a title that is too wide, with pauses at
  both ends, at a chosen speed), plus a text size in points and left,
  centre or right alignment. One layout implementation in the shared
  renderer serves the preview and the devices, at every key size; templates
  and plugin labels are resolved before they are fitted, so plugins get the
  modes without changes. Scrolling keys animate only on the shown page of a
  connected device, at most 15 frames a second, without writing unchanged
  frames, and stand still in the preview when the system reduces motion
  (`docs/key-text.md`). Existing layouts keep their wrapped titles.

- Database schema 12: folder keys are core navigation controls. A key
  that opens a folder of its page has exactly one binding, a press that
  opens the folder at once (no gestures); saving, importing and the agent
  enforce it (`invalid.folderControl.*`). Migration 12 (encrypted backup
  first) keeps such keys opening and moves their other bindings to the
  layout's recovered list with a migration note; the key's Inspector shows
  only the folder's settings and "Recovered gestures (n)" with *Move to a
  free key* and *Discard*. Imports of older exports get the same rule with
  a warning (`docs/data-model.md`, "Folder controls").

- A shared **Icon Library** and **Background Library** for every
  configurable key. The Icon Library has 471 built-in Lucide icons in 19
  categories (offline, searchable, drawn by the keys' renderer, so the key
  looks as its tile), your imported icons (My Icons) and plugins' icons. The
  Background Library starts with Transparent, Black and White, then solid
  colours (any custom colour), built-in gradients, your images and plugins'
  backgrounds. Keys store only the asset's id; gradients and images are
  rasterised for the device. A key whose plugin asset is unavailable keeps
  it, draws the device default (no icon of its own) and draws it again
  once the plugin is back.
- Plugins can contribute icons and backgrounds (plugin API 1.8,
  `contributes.visualAssets`): PNG icons, PNG or JPEG images and gradients,
  packaged, signed and checked like every other package file; no plugin
  code runs for them.
- Plugin API 1.9, the platform for moving Git, Docker, Workspace, Projects
  and Workflows into DeckPilot's own plugins (reviewed in
  `docs/marketplace/module-migration.md` §7): manifest permissions `tools`
  (brokered `git` and `docker` limited to an allowlist of subcommands and
  options, with denylisted flags refused, separate network and modify
  grants), `resources`, `projectContext` and `hostViews`,
  `openUrl.fromParams`, `resource` parameters and the `workflows` and
  `projects` views, with their grant tiers, capability operations, broker
  checks and SDK calls. Only plugins shipped inside the app can declare
  them; third-party and registry packages are refused. The agent carries
  out `resource` parameters and `resource.resolve` (opaque handles bound to
  one invocation and plugin, labels only, the declared kinds only, project
  roles only with an active project and Projects on, audited) and answers
  the other operations as not implemented.
- Plugin API 1.9's project context: `project.current` and `project.list`
  (ids, keys and names of the active profile's projects), and
  `project.select` and `project.cycle` only in runs the user started, never
  from a lifecycle event or a schedule, so a plugin cannot loop on the
  switch it caused. A switch is applied like one from the app and its
  `projectChanged` event names the plugin. `profile.read` answers the
  granted scopes. Variables a plugin declares with a `host:project.id`,
  `.key` or `.name` source carry the project in the context, published by
  DeckPilot only while the plugin is enabled and holds `projectContext`.
  Every operation needs an active Projects feature and is audited.
- Plugin API 1.9's `tool.run`, carried out by the agent: the user's own
  `git` or `docker` (the executable, context and time limits set for the
  built-in Git and Docker modules, or the agent's `PATH`, plus Homebrew's
  and Docker Desktop's folders on macOS; the file must be named `git` or
  `docker`), never a shell, with every argument
  checked again at run time against the denylists, the host's table, the
  manifest policy and the plugin's own declaration (a manifest can only
  narrow), typed values that never start with `-`, and a canonical
  command line with the host's fixed prefix (`-C <handle> --no-pager
  --no-optional-locks` and hardening configuration: no `gpg` on `log`, no
  `ext::`, `file://` or remote helper transports, no credential prompts;
  docker's `--context`, and the compose file, folder and project name
  taken from the binding, never from the plugin). git works only on the
  bound folder's own repository (never one above it), compose only on a
  compose file inside the bound folder. The working directory is a
  resource handle of the invocation; the environment is an allowlist (no credentials, no git or
  compose overrides, `SSH_AUTH_SOCK` only for `ls-remote` with
  `tools:git:network` or an `ssh://` docker engine). `ls-remote` contacts
  only a remote `git remote` lists. Time limits per class (10 s local git,
  20 s network, 30 s docker reads, 300 s docker changes; the plugin may
  only shorten them), output caps (128 KiB, 64 KiB for logs, 16 KiB of
  errors), URL credentials (userinfo and token or password query
  parameters) removed from the output, at most 4 runs per
  plugin and one modifying run at a time; the process group is stopped on
  the deadline, an abort and a revoked grant. Docker changes need
  `tools:docker:modify` (off by default) and a run the user or their work
  session started. Every run is audited by subcommand, option names,
  handle label, exit status and byte counts, never by value. A program that
  leaves its process group no longer keeps a run waiting past its time
  limit.
- Plugin API 1.9: optional permissions. An action can name the sub-grants
  it needs (`requiresPermissions`: `tools:docker:modify`,
  `tools:git:network`, `resources:open`, `resources:paths`,
  `projectContext:select`, `openUrl:from-params`); the plugin is enabled
  without them, and only the actions naming one wait for it ("needs the
  permission …") until it is granted. The consent dialog and Settings ›
  Plugins show each one with its own switch, off by default when it is
  high risk. Docker's Compose up, down and restart name
  `tools:docker:modify`, so the Docker plugin's reads work without it.
- Plugin API 1.9: docker's `ps`, `logs` of a container, `version` and
  `context show` run without a resource, in an empty folder of the
  agent's own (the Docker plugin's status, containers and logs no longer
  need a Docker environment or a project); `resource.open` opens a file or
  folder inside a bound folder (`path`, kept inside it, links included),
  so the Workspace plugin's `path` works as the built-in's; a key state
  call can read which key it is (`run.context`'s `keyScope`), so Git and
  Docker keys that differ only in their resources keep their own state,
  and Compose up and down keys show their toggle again.

### Changed

- The GitHub, GitLab, Jira, Git, Docker, Workspace and Projects built-in
  modules are replaced by their bundled first-party plugins
  (`deckpilot.github`, `.gitlab`, `.jira`, `.git`, `.docker`, `.workspace`,
  `.projects`), now their only implementation
  (`docs/integration-modules.md`, "Moved to first-party plugins"). Existing
  keys, actions and workflows keep their ids and are never rewritten: they
  run again once the plugin is allowed (installed, enabled and, where it
  asks, consented in Settings › Plugins), and until then they are
  unavailable with the reason; there is no built-in fallback. An upgrade
  from 0.9.x migrates as before. Settings, credentials, projects and
  resource bindings are preserved. A build or a start without plugins has
  no project switching: the agent refuses it with "the Projects plugin is
  not active", and nothing is deleted.
- In builds with plugins, Workflows and Projects are what their plugins
  make them: the Workflows screen and its navigation entry only while
  `deckpilot.workflows` is enabled, and the Projects screen, the active
  project in the status bar, its dashboard card and every project control
  (project parameters, `{project.*}` hints, "while project" conditions, a
  workflow's project permission) only while `deckpilot.projects` is.
  Enabling or disabling the
  plugin shows or hides them at once. Nothing is deleted: keys that run
  workflows still run them, and graph workflows already on keys show
  read-only with the reason; Multi Actions stay the key editor's own. The
  agent refuses project requests while no project context is active
  (`projectsOff`), the app refuses workflow and project management while
  the plugin is off (`invalid.pluginFeatureOff`), and plugin answers carry
  the new optional `statusItems` and `dashboardCards` (no protocol
  change). Git, Docker, Workspace, GitHub, GitLab, Jira and Projects no
  longer have module cards or settings pages there: their plugins' pages
  replace them. Builds without plugins keep the Workflows screen.
- This computer's resource bindings moved from the Projects screen to
  **Settings › Resources**, which works without the Projects plugin (the
  core's `system.open-*` launchers use them).
- The key header: clicking the key preview opens one menu with an **Icon**
  and a **Background** section (library, import, paste, remove; background
  library, custom colour, reset to the device default); the Background row
  under the title is gone. **Show title** is a switch under the title
  instead of a checkbox in the title popover.
- A folder key's title is the folder's name: renamed in the key header,
  shown on the key, in the breadcrumbs and the Page Navigator; the separate
  folder name field is gone. A folder key title that differed from its
  folder's name is kept (schema 13 migration, after the encrypted backup,
  and imports) and offered as the folder's name or discarded.

- Keys that set no colours take their device model's defaults, the same
  for every kind of key: on the Stream Deck MK.2 (and XL and +) a
  transparent background on the black display and white text. Action,
  workflow, folder, Back and notice keys no longer get a dark tint of their
  own; a live state's accent colour and colours you chose are unchanged.
  The device and the editor's previews draw the same colours, and the
  editor's colour fields and contrast hint show the model's defaults. A
  key's background can now be set to **Transparent**, which versions up to
  0.9.0 cannot read.

- The device editor's Inspector shows only real settings: it is empty when
  nothing is selected and for a folder's protected Back key, has no
  instruction paragraphs, and leaves out actions a control cannot run
  instead of listing them disabled.

- A key title containing a line break now breaks there.
- The IPC protocol is version 12: plugin dialogs, sent only to an app that
  announces the `pluginDialogs` feature. Apps and agents of protocol 11 work
  with it unchanged.

### Fixed

- The Notifications, GitLab and Jira plugins that come with DeckPilot are
  now version 0.1.1: they were rebuilt with the current plugin SDK under
  0.1.0, so an installation upgraded from 0.9.0 would have kept its 0.1.0
  copy and shown the plugin as broken. A release check now refuses a
  bundled plugin with the version of a released one but other files.
- *Choose from icon library…* showed only the icons imported into the
  profile, so on a new installation it was empty: the library had no
  built-in collection and plugins' icons were never listed.
- The preview's **Test action** no longer says the device shows another
  page while it shows the editor's page (it compared the page's name with
  its id).
- An icon imported (or deleted) in the editor now reaches the device's keys
  at once: the agent reloads the configuration.

## [0.9.0] - 2026-11-20

### Changed

- Settings open inside the main window instead of a window of their own,
  and the gear is highlighted while they are shown. Settings reopen at the
  section shown last. The device editor keeps its page, key, inspector and
  unsaved changes while the settings are open.
- The toolbar no longer has back and forward buttons, and ⌘[ / ⌘] (Alt+← /
  Alt+→ on Windows and Linux) and the mouse's back and forward buttons no
  longer navigate. The rail, the device and profile selectors, the
  Marketplace, the settings and plugin entries lead to every view; the
  rail's Device Editor returns to the editor from anywhere.
- Settings and the app's pages use a quieter desktop layout: section
  headings, setting rows with the control on the right, hairline separators
  and inline status instead of cards, shadows and large padding. Controls
  move under their label in narrow windows.
- Settings › Profiles lists profiles in a compact table (name, last
  modified, status, actions) with Make active and a menu for rename,
  duplicate and delete; the profile being edited shows its description and
  counts as a short details list.
- The Dashboard, Action Library, Workflows, Projects, Work Session,
  Variables and the plugin Marketplace (catalog, plugin details, installed
  plugins, updates) follow the same layout.
- The settings sidebar is more compact and starts with its search; each
  settings page shows its title and description at the top.
- Scrollbars are thin and quiet everywhere: a 6-pixel thumb on a
  transparent track that darkens while the pointer is over the scrolling
  area and more while it is dragged. High-contrast modes use the system's
  colours.
- The navigation rail is always collapsed to icons, with each page's name
  as a tooltip and a clearer mark on the current page. The toolbar's sidebar
  toggle and the ⌘B / Ctrl+B shortcut are gone.
- The encrypted storage now uses SQLCipher 4.20 (through rusqlite 0.42),
  previously 4.19. The file format and key derivation settings are
  unchanged, so existing databases open as before. The compatibility test
  opens a database written by 0.8.0 with the new build, and a database
  written by the new build with 0.8.0.
- Keys on the device and in the editor's preview are drawn with the Inter
  font instead of the pixel font, and show their action's icon above the
  title (the icon the app shows for it; an imported icon still replaces
  it). Polish letters keep working.
- The device editor's preview is centred and scales with the window. Page
  navigation (previous, page, next, add page) sits directly under it;
  renaming, deleting, the page tree and Move or Copy are in Manage pages.
- The editor's Action Library uses compact rows with category headings; a
  drag shows the action's icon and name.
- System monitor keys show their value under the title: `23%`,
  `12.4/32 GiB`, `↓ 2.1 MB/s` / `↑ 340 kB/s`, `68% used`.
- The editor's preview draws each key at the size it is shown on the
  screen, Retina displays included, instead of enlarging the device's
  72-pixel image, so icons and titles are sharp. The device still gets
  images at its own size. Empty keys are drawn in the editor's key tone in
  both themes.
- Keys are drawn with a slightly smaller icon (about two fifths of the key
  above a title, a little over half without one), a little more room
  between icon and title, and a smaller status dot, on the device and in
  the preview.
- The device editor no longer has a "Preview with project" selector.
  Labels such as `{project.key}` show the profile's active project, as on
  the device. Projects, their assignments and project actions are
  unchanged, and the editor works the same with the Projects module
  disabled or not installed. The hint about project placeholders in the
  action editor appears only with the Projects module, and the Work Session
  controller is offered only with the Work Session module (keys that use it
  keep it).
- The editor's Action Library is always shown at one fixed width; it can no
  longer be collapsed or resized, and the width and collapsed state earlier
  versions remembered are forgotten. In a window narrower than the main
  window's minimum (860 × 560), which only some Linux window managers
  allow, it sits under the editor instead of beside it.
- The toolbar has no "Device Editor" title. The device and profile
  selectors appear only where they apply: in the device editor both; on
  the Action Library, Workflows, Projects and Work Session pages the
  profile; in the settings, the Marketplace, the dashboard and the Layouts
  page neither. Settings show "Settings / section" in the toolbar and their
  title once, on the page. Leaving the editor for any view and coming back
  keeps the device, profile, layout, page and selected keys.

- The plugin database (`plugins/plugins.db`, builds with plugins) is
  upgraded to schema 5, which records the plugins installed only as
  dependencies. An encrypted copy of the previous file is written to
  `plugins/.backups` first. DeckPilot 0.8.1 refuses the upgraded plugin
  database (its other features keep working); to go back, restore that
  copy as `plugins.db`. The configuration database is not changed by this.
- The configuration database is upgraded to schema 10 (an encrypted
  backup is made first). DeckPilot 0.8.1 and earlier cannot open the
  upgraded database; to go back, restore the `deckpilot-schema9-…` backup.
  Exports of selected profiles remain readable by earlier releases; a full
  export that includes layouts no profile uses requires this version.

### Added

- Plugin API 1.4: a plugin view may declare `context` (`none`, `device`,
  `profile` or `device+profile`) in `contributes.views`, the toolbar
  selectors the app shows with it (`none` when absent). The declaration
  gives the plugin no data and no permission. Manifests without it are
  unchanged; agents up to 0.8.1 (plugin API 1.3) refuse manifests that
  use it.
- The editor's preview shows live values (e.g. CPU usage) as the device
  does, read by the agent; it says when values are stale or unavailable.
  IPC protocol 11 (`watchKeyStates`); older agents and apps keep working
  without it.

- Shared layouts. Layouts are now resources of their own: one layout can
  be used by several profiles, and editing it changes it everywhere it is
  used, while each profile keeps its own projects, variables, workflows,
  layout order, default layout per device and page state. A new Layouts
  page in the navigation rail lists every layout with the profiles that use
  it and the devices it fits; layouts can be created, renamed, duplicated
  (an independent copy), assigned to or removed from profiles, and deleted
  after confirming the profiles that use them. Removing a layout from a
  profile never deletes it. Settings › Profiles lists each profile's
  layouts, and the device editor can open, add and switch between shared
  layouts.
- Switch layout and Back to previous layout (Navigation actions) move one
  device between the active profile's layouts without changing the
  profile; each device remembers its layout across restarts, and the way
  back is kept per device and profile. Switch layout keys are titled with
  the layout they show, and Back shows when there is nothing to go back to.
- Plugin dependencies (experimental plugins, plugin API 1.4; the agent now
  provides 1.4). A plugin manifest can declare the plugins and built-in
  modules it needs, required or optional, each with a version range, and
  actions can name the optional ones they need. Installing a plugin from
  the Marketplace first shows the whole plan: every plugin and built-in
  module it needs, in install order, why each is needed, and each
  plugin's own permissions. Every package is downloaded and checked
  against the signed registry before anything is installed, nothing is
  installed until you confirm, and if a step fails, what was done is
  undone. A dependency never gets the permissions of the plugin that needs
  it. Optional integrations are installed only when you select them;
  without one, only the actions that use it are unavailable. Plugins that
  others need cannot be turned off or uninstalled on their own: the
  Marketplace shows which plugins are turned off with it. Plugins
  installed only as dependencies are offered for removal, never removed
  unless you check them. Updates and rollbacks never move a plugin to a
  version that another installed plugin does not accept. Plugin details
  list a version's dependencies and optional integrations with their state
  here. Manifests without dependencies work as before. See
  docs/marketplace/dependencies.md.

### Fixed

- Windows: the settings window, and any other window opened from the app
  (export, import, logs), was created but never shown, so Settings could not
  be opened and no profile could be created. Opening a window no longer
  blocks the thread the window needs.

### Security

- Key fonts are read with skrifa (maintained) rather than ttf-parser
  (unmaintained, RUSTSEC-2026-0192).

## [0.8.1] - 2026-11-19

### Security

- The plugin sandbox uses Wasmtime 50.0.2 (was 50.0.1), which fixes the
  Wasmtime advisories of 2026-11-16 (RUSTSEC-2026-0566 to 0573). One of
  them applies to DeckPilot's sandbox, which is built without Wasmtime's
  `gc` feature: a plugin module using a function subtype check could make
  its plugin host process abort (RUSTSEC-2026-0570). Each plugin runs in
  its own sandboxed host process, so the abort stopped only that plugin,
  never the agent or other plugins.

### Fixed

- `deckpilot-registry package` checks each file path the manifest names
  before reading it, so a path such as `assets/../../icon.svg` is refused
  without reading anything outside the plugin directory. Such a package was
  already refused; only the read happened first.

## [0.8.0] - 2026-11-18

### Added

- System monitor keys. The System module has four new read-only actions,
  CPU usage, Memory usage, Network throughput and Disk space, whose keys
  show the value live: `CPU 37%` with a chart of the recent values,
  `RAM 62%`, the bytes per second received and sent (of one network
  interface, or of all but loopback added up), and the free space of the
  volume a folder is on. A status mark turns amber or red at thresholds
  you choose (CPU and memory 70% and 90% by default, disk 20% and 10%
  free). Pressing the key reports the value, which later workflow nodes
  can use. The values are read only while such a key is shown, at most
  every 2 seconds (disk: every 30 seconds), once for all keys.
- Actions declare which controls they work on: keys, dials (encoders) or
  touch zones, and which inputs of each (press, click, long press, a turn
  either way, a tap…). Every built-in action does: one-shot actions work on
  keys; Next page, Previous page, Brightness and the project switching
  actions also work on a dial, once per turn or press. Actions of plugins
  work on keys, as before. See `docs/device-controls.md`.
- Plugin API 1.3: a plugin's manifest can declare which controls and
  inputs each of its actions works on (`controls`, for example a dial's
  turns), and up to four toolbar entries (`navigation`) that open views
  DeckPilot draws itself: the plugin's variables, its actions or its
  settings (`views`). A manifest using them needs `"pluginApi": "^1.3"`.
  Without `controls` a plugin action still works on keys only, and
  `device.requires` grants no dial. The Rust plugin SDK has
  `Action::controls(..)`. See `docs/marketplace/sdk/manifest.md`.
- Toolbar icons of plugins are checked when a package is built and
  installed: PNG or WebP up to 256 KiB and 512×512 pixels, or SVG up to
  64 KiB without scripts, event handlers, external, `data:` or
  `javascript:` links, style imports or entities. The agent re-checks and
  sanitizes them each time it serves one, and the app shows them only as
  images, with its own icon when there is none to show.
- The Device Editor explains which actions fit the selected control. In
  the Action Library, actions that cannot run from it stay visible but
  disabled, with the reason ("Requires a dial. The selected Stream Deck
  MK.2 key supports press actions only."), and **Compatible only** hides
  them. Dropping such an action on a control is refused, shown on the
  control and announced; the inspector offers each trigger only the
  actions that can run from it, says why a saved binding is kept but not
  run, and a refused save names the trigger as the editor does.
- Toolbar entries of enabled plugins, left of the notifications: each
  opens a view DeckPilot draws, the plugin's live variables, its actions
  in the Action Library or its settings. Their icons are shown only as
  images (DeckPilot's own icon when there is none), more than fit are
  under *More plugin views*, the order can be changed from an entry's
  context menu and is kept on this computer, and they go away when the
  plugin is disabled or uninstalled.

### Changed

- A key, dial or touch zone bound to an action that cannot run from it (a
  dial turn bound to a key-only action, for example) no longer runs it.
  The binding is kept as it is, shows as unavailable, and the app's status
  bar says why the first time it is used. Saving a layout refuses a new
  binding like that with the reason; bindings already saved stay and are
  listed, so every existing profile can still be saved. Imports keep them
  and warn. Nothing is removed or converted, and a binding works again as
  soon as a compatible action is installed. Key bindings are not affected:
  every built-in action still works on every key gesture.
- macOS: closing DeckPilot's window (the close button or ⌘W) now keeps the
  app running in the background and takes its icon out of the Dock, like
  Docker Desktop. The tray's *Open DeckPilot*, or opening DeckPilot from
  Finder, Spotlight or the Dock, brings the window and the Dock icon back
  at once, still unlocked. ⌘Q (Quit DeckPilot UI) and the tray's Quit work
  as before.
- A new main window. DeckPilot opens with the Device Editor. The toolbar
  at the top chooses the device (connected devices first, the other
  models as "Not connected") and the profile to edit, and has
  notifications, the Marketplace and the settings at the right; the
  Dashboard, the Action Library, Workflows and module pages are in a slim
  navigation rail at the left.
- In the Device Editor, the Action Library is a sidebar at the right that
  can be resized and collapsed (an overlay in narrow windows), and the
  key inspector is below the device. The device follows the light or
  dark theme.
- The settings open in a window of their own, at the page asked for, and
  now include Profiles. A theme chosen there applies to every window.
- The Marketplace opens from the toolbar as a view of the main window;
  installed plugins are also managed in Settings › Extensions › Plugins.
- Notifications are in the toolbar, with the number of unread ones,
  instead of the status bar.

### Fixed

- Opening the plugin database no longer takes its write lock when its
  schema is already current, and waits for another process's lock while it
  checks the key. Before, the agent and anything else opening it at the
  same time could wait on one another until one failed with "database is
  locked", and a busy database could be reported as a wrong key.
- Linux: the `.deb` and `.rpm` packages now depend on the AppIndicator
  library the background agent's tray icon uses
  (`libayatana-appindicator3-1` on Debian and Ubuntu; the `.rpm` requires
  `libayatana-appindicator3.so.1`, on Fedora from
  `libayatana-appindicator-gtk3`). Where it was not installed,
  for example on a fresh Ubuntu 24.04, the agent of 0.7.0 stopped right
  after starting ("Failed to load ayatana-appindicator3"), and the app
  showed that the background agent was not running. Installing
  `libayatana-appindicator3-1` by hand works around it in 0.7.0.
- macOS: the background agent no longer shows a DeckPilot icon in the Dock
  for a moment when it starts, or for the whole life of a second agent
  process that stops because one is already running.
- A plugin update whose module the plugin host refuses (for example one
  that does not implement the actions its manifest declares) is no longer
  installed: the update fails and the installed version keeps running.
  Before, the update was applied and every action of the plugin failed
  until it was rolled back by hand.
- Linux: the AppImage's background agent could not start on newer
  systems such as Ubuntu 24.04: the AppImage did not include the
  AppIndicator library, and the system's copy cannot be loaded next to the
  older GLib the AppImage carries ("undefined symbol:
  g_once_init_leave_pointer"). The AppImage now includes the library and
  the libraries it needs.
- The background agent keeps running without a tray icon when the tray
  cannot be created, for example when the AppIndicator library is
  missing, instead of stopping. The app can still be opened from the
  application menu.

### Security

- Plugin requests are refused for every address the plugin broker refuses,
  including tunnel and translation ranges (6to4, Teredo, local-use NAT64,
  site-local IPv6 and the 6to4 relay range), not only private ones.
- A plugin request under a server path the user allowed (such as
  `https://ghe.example.com/api/v3`) is refused when an encoded `/`, `\` or
  `.` (`%2f`, `%5c`, `%2e`) would make a `..` segment once a server
  decodes it, such as `/api/v3/..%2fadmin`, which leads outside that path.
- Control characters in a plugin's log messages are escaped, so a plugin
  cannot forge lines in DeckPilot's log.
- The plugin module the host runs is checked against its integrity record
  byte for byte as it is loaded, not only before it is read.

## [0.7.0] - 2026-11-17

### Added

- The plugin Marketplace. Settings › Extensions › Plugins lists the
  plugins of DeckPilot's plugin registry
  (<https://knittingcode.github.io/deckpilot-plugins/>): browse and search
  them, read each plugin's description, version and the permissions it
  asks for, and install it after agreeing to those permissions. Installed
  plugins can be enabled and disabled, configured, bound to keys like any
  other action, updated (with a new consent when an update asks for more),
  rolled back and uninstalled, with or without their settings.
- Plugins run as WebAssembly in a separate, sandboxed plugin host, now
  part of every installer (signed and notarized on macOS, with one
  entitlement, for executable memory). A plugin gets only what it declares
  and you granted: the network hosts it names, notifications, its keys and
  its own storage. It never reaches files, other programs or your stored
  credentials directly.
- The registry is checked on every refresh against its root keys, which
  are built into DeckPilot: its signed key set, index and timestamp, and
  every package by its size and SHA-256. A stale, rolled-back or tampered
  registry is refused, and plugins that are already installed keep
  working. Only a registry whose root-signed key set allows it may serve
  DeckPilot's own `deckpilot.*` plugins, and the plugins built into
  DeckPilot can never be replaced from a registry.
- The first Marketplace plugins, by DeckPilot: Air Quality (Polish air
  quality stations, data from GIOŚ), Markets (ECB euro reference rates,
  via Frankfurter), Pomodoro, Break & Hydration, and Memory (a game on your
  keys).

### Changed

- The GitHub, GitLab and Jira integrations and notifications now run as
  plugins bundled with DeckPilot. On the first start after the update,
  each configured integration moves to its plugin: its settings are
  copied, and a stored token or a server on a private network is used by
  the plugin only after you agree. The built-in integration keeps working
  until the move is complete, and again whenever the plugin fails.
  Configurations the plugin cannot serve yet, such as GitHub Enterprise,
  stay on the built-in integration.
- Plugins are on by default. Start the agent with `--disable-plugins`, or
  set `DECKPILOT_ENABLE_PLUGINS=0`, to turn them off; the built-in
  integrations then run as before.
- Updating from 0.6.0 does not change the configuration database: plugin
  state is kept in a separate encrypted database, created after you
  unlock DeckPilot. 0.6.0 can still open the same data, without the
  plugins' changes and without credentials entered only into a plugin
  (docs/marketplace/module-migration.md, "Rollback and downgrade").

## [0.6.0] - 2026-11-17

The first public release. It also includes the changes of the
unreleased versions 0.1.0 to 0.5.0, which are recorded in the project's
CHANGELOG.md.

### Added

- The app and the agent negotiate their protocol and the capabilities that
  come with it, so a newer app works with an older agent (and the other way
  round) for what both support, says which features need an agent restart,
  and never sends a request the agent cannot understand. Agents too old for
  this app are reported as needing an update.
- Structured forms for module actions: command arguments and Compose
  services are edited as reorderable lists (shown as the exact list passed
  to the program), HTTP headers and query parameters as rows with duplicate
  and secret warnings, the request body in a JSON editor, and credentials
  are chosen from those stored on this computer. Stored actions keep their
  format. Actions that change things say so before they are saved.
- Upgrading a 0.5.0 configuration is tested with a real database created
  by 0.5.0-2: everything is kept, the encrypted backup is restorable, and a
  wrong key or a newer schema leaves the file untouched.
- The agent reports running workflows. Updates wait for them, and
  restarting the agent from the app asks before interrupting them; nothing
  ends a workflow silently.

- System module: open applications, web pages, files and folders, run
  commands and check whether a program is running. Applications, folders
  and programs come from resources bound on each computer. Commands run
  without a shell, with an argument list, a time limit, bounded output and
  a minimal environment; running them is off until allowed in Settings ›
  System on this computer. Their output reaches later workflow nodes but is
  never kept in history.
- Git module: status, branch, changed files, last commit and remote state
  of a project's repository, and opening it. Uses the repository of the
  workflow's project or an explicitly chosen project, never changes the
  active project, and never changes a repository. Remote state is what was
  last fetched unless a refresh is asked for (`git ls-remote`, which
  changes nothing locally). Detached HEADs, branches without commits and
  missing remotes are reported as such.
- Docker module: Docker availability, containers, Compose project status,
  Compose up, down and restart, and container or service logs. Every
  command names its Docker context (remote contexts work too) and Compose
  projects come from project resources. Starting and stopping services is
  off until allowed on this computer; down never removes volumes; logs are
  bounded and never followed.
- HTTP module: requests (GET, POST, PUT, PATCH, DELETE with query,
  headers and a JSON or text body; typed status, headers and body; a value
  read by JSON pointer) and health checks. Requests to this computer and
  private networks are refused unless allowed on this computer; every
  address and redirect is checked. Credentials are stored on this computer
  and used by name — never in a workflow or an export, only over https,
  and never shown. Responses are bounded; TLS verification is always on.
- Notifications module: show a notification (title, text, severity) or a
  summary of the workflow run, as a desktop notification and in the status
  bar. Text is plain and bounded; a notification that cannot be shown does
  not stop the workflow unless marked critical. Preferences: desktop,
  status bar and the least severity shown.
- Development seed: *Start Work* and *End Work* example workflows that
  combine the Git, Docker, System and Notifications modules using only
  logical resources (development data only; a new installation stays
  empty).
- Action types declare what running them does (read-only, opens something,
  changes things) and failures carry a stable error code; both are shown in
  the workflow editor.
- GitHub, GitLab and Jira modules (read-only): the signed-in account,
  repositories and projects, pull and merge requests with review requests,
  checks and pipelines, Jira issues and saved filters, and opening their
  pages. Tokens are stored credentials used by name, sent only to the
  configured server over https and scrubbed from every result; rate limits
  are reported with the time to wait. Searches are built from fixed
  templates, never from free text.
- Sub-workflows: a workflow can declare typed inputs and outputs and be
  called from another workflow's *Call* node. Recursion is refused, nesting
  is limited, and sensitive inputs and outputs are never kept in history.
- Workflow triggers: workflows can start on a schedule (every few minutes,
  daily or weekly at a local time) or when the agent starts, a profile is
  activated, the project changes or a device connects or disconnects.
  Missed times are skipped, never caught up; a trigger never starts a
  second run of a workflow that is still running, and triggers can be
  paused per workflow.
- Workflow variables: typed variables local to one run, set with a *Set
  variable* node and read like any other output. Parallel branches must
  agree on a value before they join; sensitive values stay in sensitive
  variables.
- Live key state: actions can show a state on their key (an indicator,
  a short detail, progress, on/off). Git keys show the branch and whether
  it is clean, Docker keys show what is running, and workflow keys show
  progress while their workflow runs. States refresh only for keys that
  are shown, at most four at a time, and only changed keys are redrawn.
- Key appearance: background and text colour, font size, title position
  and custom icons per key. Icons are imported from PNG or JPEG, scaled to
  at most 256 px and re-encoded, which drops embedded metadata. The app and
  the agent draw keys with the same renderer.
- Layout editor: multiple selection, keyboard navigation, copy, cut, paste
  and duplicate (also across pages), undo and redo, drag and drop from the
  library and between keys, a context menu per key, and page navigation
  with a breadcrumb.
- Run details in the workflow builder: a timeline of the run with parallel
  nodes on their own lanes, the slowest nodes, retries with their waits,
  failure details with what the error code means, and previews of declared
  outputs (sensitive ones are never shown).
- New step workflows can be created from the workflow switcher and the
  title bar.
- Workspace module: open a file in an editor (VS Code, Cursor, JetBrains
  IDEs, Zed, Sublime) at a line and column, open up to ten web pages, and
  open a project's editor, repository, documents and pages at once from its
  resources. It uses no shell and changes nothing.
- Page tree: pages can be placed in folders, reordered, and moved or copied
  with their subpages, also to another layout when its device supports
  every key. Back returns to the page's folder; a page in a folder without
  a way back gets an automatic Back key on its first free key. Existing
  layouts get their tree inferred without being rewritten.
- Appearance in the layout editor: colours with a contrast hint, text size
  and title position, an icon library with usage counts, PNG and JPEG
  import checked before upload, and previews drawn by the same renderer as
  the device. Changes apply to every selected key and can be undone.
- One variable registry: modules declare their own read-only variables in
  their namespace (`{{ projects.current.key }}`,
  `{{ workSession.elapsedSeconds }}`), the core keeps only system
  variables, and one resolver serves actions, workflows, keys and previews.
  `system.project.current.…` and `system.work.session.…` keep working
  exactly as before, as deprecated aliases that are never rewritten. A
  module's own ids are reported as unavailable while the module is
  disabled.
- Key gestures: a key can run a different action, workflow or page for a
  click, a double click and a long press, each with its own parameter
  overrides. A press resolves to at most one gesture, and a click waits
  only for the gestures the key uses. Timings default to 300 ms for a
  double click and 700 ms for a long press (Settings › Devices) and can be
  set per key. Keys without gestures, including every existing layout,
  keep reacting to the raw press as before.
- Stateful keys and the Work Session: a key can change its operation with
  the state of a built-in state machine. The Work Session key starts a
  session (running an optional start workflow), verifies the end with an
  optional verification workflow and finishes the session with a click
  once it is ready; the session is operated from the key only. The key
  shows the state and a live timer. The Work Session page shows the live
  state, the last verification and notices, holds the settings, assigns
  the key, and lists the history of sessions. Sessions survive agent
  restarts, and only finishing stops the timer.
- Shared variables: named, typed values (`{{ shared.… }}`) defined
  globally, per profile or per project and used by actions, workflows and
  keys. The Variables page in Settings lists every variable (core, module
  and shared) with search, filters, owner, access and the current value
  when it is safe to show; shared variables are edited there, and a
  variable that is still used cannot be deleted or retyped. A variable
  picker with live previews inserts references in action parameters and
  workflow node mappings. Sensitive values are never shown or exported.
- Keys that turn pages: *Next page* and *Previous page* move a device
  along the pages of its layout (the pages in no folder), with or without
  wraparound, and *Page indicator* shows where it is, such as 2/5. Any key
  label can use `{page.number}`, `{page.count}` and `{page.name}`. Existing
  layouts keep their pages and folders as they are.
- *Switch profile* on a key: the next or previous profile, or one specific
  profile chosen from the profiles that exist. Every connected device
  follows. A key whose profile was deleted says so and changes nothing.
- A folder can close by itself after one of its keys ran (a switch on the
  folder's page in the layout editor).
- A device comes back on the page it showed: when a profile becomes active
  again, and after the agent restarts. Folders are closed.
- Folders in the layout editor: drag *New folder* onto an empty key or
  choose it in the key's menu, double-click a folder key to enter it, and
  create folders inside folders. A key that already does something is
  never overwritten. Deleting a page asks first and says what goes with it.
- The layout editor's library is one searchable list with groups that
  fold, and it offers the actions that need no settings (*Next page*,
  *Switch profile* and the like) directly: dropped on a key, the action is
  created, or the one that exists is reused.
- *Brightness* on a key: set the display brightness of the devices to a
  level, or step it brighter or dimmer.
- Single click, double click and long press of a key are slots in the
  layout editor: drag an action, a workflow or a page onto one to set or
  replace what the gesture does, and remove it with one click.
- *Multi Action* in the layout editor: drag it onto a key or a gesture
  slot and add its steps right there, with delays between them (*Delay*,
  10 ms to 5 minutes). It is an ordinary step workflow, so it runs in the
  agent with progress, cancellation and history, and appears on the
  Workflows page too; *Edit steps* on a key opens any step workflow it
  runs. Workflows saved by earlier versions are read and kept unchanged.
- *Random action* on a key: runs one of several saved actions or
  workflows, picked at random, optionally with weights and never the same
  twice in a row. The pick runs as its own key would.
- *Multi Action Switch* on a key: two to eight states, each running an
  action, a workflow or a Multi Action, with its own title and glyph on
  the key. A press runs the current state and moves on when the run
  succeeds (optionally also when it fails); each key keeps its state
  across restarts. The states are edited in the Action Library.

### Fixed

- Key labels keep their accented letters: Polish (ą ć ę ł ń ó ś ź ż and
  their capitals) and the rest of Latin-1 and Latin Extended-A, `°`, `€`,
  and typographic quotes and dashes are drawn on the device instead of
  `?` (“Mgła”, “12°C”). Characters the key font still lacks are `?`, as
  before.
- Dragging one key onto another in the layout editor moves or swaps the
  keys again; it did nothing.
- HTTP, GitHub, GitLab and Jira actions run from a key or with *Run* in
  the app no longer end the agent (0.6.0-alpha.3); in workflows they
  already worked.
- Duplicating a workflow no longer briefly shows an empty editor.
- On Windows, the agent no longer fails to start when the previous
  instance is still closing its connection, and opening the configuration
  no longer fails while another process is writing to it.
- On Linux, starting a program that was written a moment earlier (for
  example by an installer) no longer fails with "Text file busy".
- Parallel branches of a workflow no longer wait for their slowest
  sibling: each node starts as soon as its inputs are ready, and a node
  that crashes fails the run instead of stalling it.
- Built-in actions: time limits longer than the engine allows are capped,
  switching the active project is marked as changing things, failures carry
  error codes, and every action icon exists in the app.
- Updates keep reaching installed versions now that the repository is
  named `knittingcode/deckpilot`: releases still announce their downloads
  under the address earlier versions accept, and the app accepts the
  repository's name in any case.
- A duplicated profile appears in the agent's profile list (the tray, the
  dashboard) at once, as a new one does; before, it showed only after
  something else made the agent reload.

## [0.5.0] - Not released (draft prereleases 0.5.0-1 and 0.5.0-2 only)

### Added

- Settings have their own navigation, grouped into General, Hardware,
  Security & Data, Extensions and Advanced, with one page per area. Back and
  forward work like in a browser and the place is remembered.
- Modules are managed in Settings › Modules: search, filters, and an
  explanation when a dependency prevents enabling or disabling one. Modules
  with settings get their own settings page.
- On macOS the toolbar is part of the window's titlebar. Page commands such
  as New workflow, Run workflow or Refresh devices are in the toolbar.
- A status bar shows the agent, connected devices (simulated ones
  separately), the active profile and project, background activity such as
  update downloads and workflow runs, and notifications.
- Workflow graphs (engine): conditions, parallel branches with joins,
  bounded loops, delays, retries, timeouts, cancellation and data passed
  between steps. Existing workflows keep running unchanged.
- A visual workflow editor: a searchable catalog of flow nodes and module
  actions, drag and drop, typed connections, a node inspector with data
  mapping, retries and timeouts, undo and redo, copy and paste, automatic
  arrangement, a minimap, and the engine's validation shown on the nodes.
  Step-based workflows can be opened in the editor; their steps are kept.
- Runs show on the workflow graph as they happen — running, succeeded,
  failed, skipped and cancelled nodes with durations, real progress, node
  results and declared outputs — with a run history per workflow, also for
  runs started from a Stream Deck or while the app was closed.
- Workflows run in the background agent, also while the app is closed, with
  live progress, cancellation and an execution history kept in the
  encrypted database. Runs interrupted by an agent restart are marked as
  such, and the app picks up running workflows when it opens.

### Changed

- The workflow editor: connections can be moved to another node, refused
  connections say why, nodes move with the arrow keys, new nodes never cover
  existing ones, and Arrange keeps branches apart without crossings. Data
  mappings are built from parts — earlier nodes' outputs with their types,
  and text — with a preview and warnings for missing references and values
  that do not fit. The inspector documents each node: module, permissions,
  behaviour, inputs and outputs. The view and open panels are remembered.

- Cancelling a workflow now reaches running actions: actions that support
  it (such as the new Wait action) stop at once, also when their timeout
  passes, and retries waiting for their next attempt end immediately.
  Cancelled steps are reported as cancelled, not failed. Actions that cannot
  be interrupted say so in the editor.

- Workflow runs have their own project context. A project selected in a run
  affects the nodes after it — including in parallel branches, whose changes
  a Join merges or rejects when they disagree — but not DeckPilot's active
  project or other runs. Changing the active project is a permission per
  workflow ("May change the active project"), applied when the run ends and
  only if the active project did not change meanwhile. Workflows saved
  earlier keep their behavior.

- Release validation: test releases (e.g. `v0.5.0-1`) are verified like
  final ones and are marked as pre-releases, so they never become the
  release the app updates to.

### Fixed

- An open configuration app now follows the background agent when the
  configuration is opened elsewhere (another DeckPilot window, the system
  key becoming available) instead of waiting at its unlock prompt.
- Windows release builds: OpenSSL is configured with Strawberry Perl.
- Linux test releases build `.deb` and AppImage (RPM rejects pre-release
  versions).
- Connecting to the agent gives up after a few seconds instead of waiting
  indefinitely when its endpoint is busy or does not answer (on Windows a
  busy named pipe was waited for without a limit).

## [0.4.0] - Not released

### Added

- The configuration is always encrypted (SQLCipher, AES-256). By default the
  key is a random key kept in the operating system's credential store
  (macOS Keychain, Windows Credential Manager, Secret Service), so DeckPilot
  opens at login without a password. A password (Argon2id) can be chosen
  instead, and you can switch in both directions.
- Settings → Security: unlock method, password change, lock now, automatic
  locking (sleep, screen lock on macOS and Linux, inactivity), when to ask
  for authentication, Touch ID on macOS.
- Sensitive operations (export, changing the protection, security settings,
  deleting the unencrypted copy) ask for authentication first.
- Encrypted configuration export and import (XChaCha20-Poly1305, Argon2id)
  with a preview, merging or replacing, selected profiles, conflict
  resolution, module and application settings, and resources to map on the
  new computer. Machine paths, keys and passwords are never exported.
- Native windows for prompts, export, import, update progress, the agent log
  and the workflow summary, sized to their content.
- Encrypted, verified backups before database upgrades, a migration history
  and module-owned schema versions.

### Changed

- Configurations of DeckPilot 0.3 are encrypted on the first start; the
  unencrypted original is kept until you delete it in Settings.
- Updates are only installed if their signature names the announced version.

### Security

- A missing database is never replaced silently; changes to the database
  files are serialized between the background agent and the app.
- See [docs/security.md](docs/security.md) for what each protection mode
  guarantees and its limits.

## [0.3.0] - Not released

### Added

- Configuration studio: Action Library, workflow editor, profiles and
  projects, per-computer resource mappings, device models and a visual
  layout designer that works without hardware.
- Modular features (General, Projects) and an application updater based on
  signed GitHub releases.

## [0.2.0] - Not released

### Added

- The background agent with a system tray, Stream Deck MK.2 support and an
  authenticated local IPC.

## [0.1.0] - Not released

### Added

- Project foundation: domain model, execution engine, SQLite storage and the
  configuration app.
