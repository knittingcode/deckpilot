# Compatibility between app and agent versions

The configuration app and the background agent ship together and normally
run the same version. They can still differ for a while: right after an
update the previous agent may still run, an older app may be started
against a newer agent, and an agent may restart under an open app. This
page says what happens then and how it is tested.

## Versions involved

| Build | App/agent version | IPC protocol | Database schema |
| ----- | ----------------- | ------------ | --------------- |
| Tag `v0.5.0-2` (signed draft test build, never published) | 0.5.0-2 | 4 | 5 |
| Releases 0.6.0, 0.7.0, 0.8.0 and 0.8.1 | 0.6.0, 0.7.0, 0.8.0, 0.8.1 | 10 | 9 |
| Release 0.9.0 | 0.9.0 | 11 | 10 |
| Release 0.10.0 | 0.10.0 | 16 | 13 |
| Release 0.11.0 | 0.11.0 | 16 | 13 |
| Release 0.12.0 | 0.12.0 | 16 | 13 |
| Release 0.13.0 | 0.13.0 | 16 | 13 |
| Release 0.14.0 | 0.14.0 | 17 | 13 |
| Release 0.15.0 | 0.15.0 | 17 | 13 |
| Release 0.16.0 | 0.16.0 | 22 | 16 |
| Release 0.17.0 | 0.17.0 | 24 | 17 |
| Release 0.18.0 | 0.18.0 | 24 | 18 |
| Release 0.19.0 | 0.19.0 | 26 | 20 |
| Release 0.19.1 | 0.19.1 | 26 | 20 |
| Release 0.20.0 | 0.20.0 | 26 | 20 |
| Release 0.21.0 | 0.21.0 | 27 | 21 |
| Release 0.22.0 | 0.22.0 | 28 | 22 |
| Release 0.22.1 | 0.22.1 | 28 | 22 |
| Release 0.22.2 | 0.22.2 | 28 | 22 |
| Current main | see `Cargo.toml` | 28 | 22 |

Besides these, 0.10.0 provides plugin API 1.9 (0.9.0 provides 1.4): the
permissions `tools`, `resources`, `projectContext` and `hostViews`, an
action's `requiresPermissions` and visual assets, accepted only from
DeckPilot's own bundled plugins
([module-migration.md](marketplace/module-migration.md) §7, §11); older
agents refuse a manifest that uses them. Git, Docker, Workspace, Projects,
GitHub, GitLab and Jira are no longer built in: their bundled plugins take
over, a 0.9.x configuration migrates through static descriptors after an
encrypted backup (`deckpilot-pre-plugin-extraction-*.db`), and keys whose
plugin is not active yet stay in the layouts as unavailable. The plugin
store (`plugins.db`) goes from schema 5 to 6 (host-held tool settings); a
0.9.x agent refuses the upgraded file and runs without plugins. The
configuration database goes from schema 10 to 13 (folder controls, folder
titles), each step after an encrypted backup.

0.11.0 changes neither the protocol nor a schema: plugin API 1.9, plugin
store schema 6, and the same bundled plugins as 0.10.0. It adds the
first-party publisher keys that official plugins from a registry must be
signed with ([publisher-signature.md](marketplace/publisher-signature.md));
the agent keeps its floors in `<data>/plugin-official/floors.json`, which
an older agent does not read.

0.12.0 changes neither the protocol nor a schema either: plugin API 1.9,
plugin store schema 6. Its nine bundled plugins are new versions, taken
from their signed releases in `knittingcode/deckpilot-plugins` (GitHub
0.2.1; GitLab, Jira and Notifications 0.1.2; the others 0.1.1), with the
same permissions as in 0.11.0. A 0.11.0 or 0.10.0 installation replaces
its bundled copies with them when 0.12.0 starts.

0.13.0 changes neither the protocol nor a schema: plugin API 1.9, plugin
store schema 6, and the same nine bundled plugins (same versions and
bytes) as 0.12.0. It adds the IPC feature `storefront` without a protocol
bump: `getStorefront`, `getRegistryListing` and `getRegistryMedia`, which
the app sends only to an agent that announces the feature (against an
older agent the app's storefront commands answer `null`). The agent caches
a verified storefront under `<state>/storefront/` and its media under
`<state>/media/`; an older agent does not read them.

0.16.0 moves the configuration database from schema 13 to 16 and the
plugin store from schema 6 to 7, in one upgrade, each after its encrypted
backup; IPC protocol 22 and plugin API 1.11, with the same nine bundled
plugins (same versions and bytes) as 0.15.0. The steps follow. A 0.15.x
agent refuses both upgraded files and changes nothing; the way back to
0.15.x is restoring the pre-migration backups (below). The upgrade of an
installed 0.15.0 `.deb` and AppImage, including the 0.15.0 agent's refusal
of the upgraded configuration, runs in the *Packaging* workflow
(`tools/ci/check-upgrade.sh`).

0.17.0 moves the configuration database from schema 16 to 17 (paused
workflow runs, below), after its encrypted backup
(`backups/deckpilot-schema16-*.db`); the plugin store stays at schema 7.
IPC protocol 24 (terminal sessions at 23, interactive workflows at 24) and
plugin API 1.12. The bundled Projects is 0.2.0 (plugin API 1.12, below);
the other eight bundled plugins are those of 0.16.0, same versions and
bytes. The migration is forward-only: a 0.16.x agent refuses
the upgraded database and changes nothing, and the way back to 0.16.x is
restoring that backup (below), which holds no runs paused after the
upgrade.

0.18.0 moves the configuration database from schema 17 to 18 (a
project's default IDE; a repository's IDE, working directory and commands,
below), after its encrypted backup (`backups/deckpilot-schema17-*.db`);
the plugin store stays at schema 7. IPC protocol 24, unchanged, and plugin
API 1.13 (`repository.open`, below). The bundled Projects is 0.3.0
(plugin API 1.13); the other eight bundled plugins are those of 0.17.0,
same versions and bytes. The migration is forward-only: a 0.17.x agent
refuses the upgraded database and changes nothing, and the way back to
0.17.x is restoring that backup (below), which holds no IDE settings,
working directories or commands saved after the upgrade.

0.19.0 moves the configuration database from schema 18 to 20 in one
upgrade (19: project variables; 20: workflow revisions, drafts and
remembered event occurrences; below), after one encrypted backup
(`backups/deckpilot-schema18-*.db`); the plugin store stays at schema 7.
IPC protocol 26 (25 for project variables, 26 for decision workflows,
below; never released apart), export payload 8 (7 with project variables,
8 with decision workflows; any other export keeps its version), the
single-workflow file of format 1, run snapshots of version 3 and graph
format 2 (written only when a decision node needs it). Plugin API 1.13,
unchanged; the nine bundled plugins are those of 0.18.0, same versions and
bytes. A variable's value with a line break no longer fills a
one-per-line parameter (decision OD-6, `docs/variables.md` §2.9): the
run fails with a message instead of passing extra arguments, shared
variables included.
The migration is forward-only: a 0.18.x agent refuses the upgraded
database and changes nothing, and the way back to 0.18.x is restoring
that backup (below), which holds no project variables, revisions, drafts
or runs paused after the upgrade.

0.19.1 is a patch release of 0.19.0 with no migration: IPC protocol 26,
configuration database schema 20 and plugin store schema 7, export
payload 8 and the workflow file of format 1, all unchanged. Plugin API
1.13, unchanged; the nine bundled plugins are those of 0.19.0, same
versions and bytes. The Terminal module gets one new machine-specific
setting, `variableShellAllowList` (the shells that may receive values of
variables, empty by default, never exported or imported;
`docs/terminal.md`). An older agent ignores it ("ignoring unknown
setting") and keeps refusing values of variables into a shell; it does
not keep the setting when it saves the module settings, so after going
back to 0.19.0 a shell may have to be added again. Actions saved by 0.19.0 with a reference typed as text are
not rewritten: 0.19.1 refuses them (`terminal-literal-reference`) until
the user chooses *Use as variables*.

0.20.0 changes no protocol, schema or format: IPC protocol 26,
configuration database schema 20, plugin store schema 7, export payload 8
and the workflow file of format 1 stay, so it needs no migration and no
backup, and 0.19.1 opens the database 0.20.0 used. Plugin API goes from
1.13 to 1.14 (below, "Plugin API 1.14 is provided since 0.20.0"). The
bundled plugins are the nine of 0.19.1, same versions and bytes, plus
`deckpilot.scripts` 0.1.0 of class `default`, which a fresh install and an
upgrade seed **disabled** until the user consents to its high-tier
`scripts` permission; an agent of 1.13 (0.19.x) does not run it. A
workflow file leaves out a Run in terminal working folder typed as a path
of this computer, as it leaves out the program and its arguments; the
format stays 1. `terminal.run` gets three Program
modes (`docs/terminal.md`, "Program modes"). The parameter kind
`resource` gains an optional field, `local_path` (absent, so false, in
everything written before and in every plugin's parameters; a plugin
manifest cannot set it): with it, the parameter also takes text, a path
on this computer. Only `terminal.run`'s `program` and `workingDirectory`
set it. The mode is the type of the saved value (`text` or `template` for
a System program or a folder written as a path, `resource` with `fixed`
or `projectRole` as before), so existing values deserialize and run
unchanged, and no resource key is read as a path. An older version (0.19.x
and before) treats such a text value as the wrong type ("expects a
resource"): the action is reported as invalid and runs nothing; actions
with a resource are unaffected either way. The editor finds the allowed executables with the
existing `resolveTerminalProgram` (protocol 23), one request per entry of
the allow-list, so it needs no new request.

0.21.0 (the Workday confirmation window,
[gestures-and-work-session.md §14](gestures-and-work-session.md#14-workday-021-the-confirmation-window))
moves the configuration database from schema 20 to 21 after its encrypted
backup (`backups/deckpilot-schema20-*.db`); the plugin store stays at
schema 7 and the workflow file at format 1. IPC protocol 27 and export
payload 9 (only for an export that needs it, below); plugin API 1.14 is
unchanged, and the bundled plugins are the ten of 0.20.0, same ids,
versions and bytes (`plugins/first-party/released-pins.json`). Terminal
sessions stay off on Windows (`WINDOWS_SESSIONS_RELEASED` is `false`, as
in 0.20.0). A workflow that maps a sensitive output of an earlier step
into `terminal.run` now fails that step with `terminal-sensitive-value`
(#622), with no schema, protocol or format change. The
migration is forward-only: a 0.20.x agent refuses the upgraded database
with `UnsupportedSchema` and changes nothing, and the way back to 0.20.x is
restoring that backup, which holds none of the three new settings (the
sessions themselves are rows 0.20.x reads, and none is rewritten by the
upgrade).

- **Schema 21** (`work_sessions::SCHEMA_21`): three columns of
  `work_session_settings` with deterministic defaults for every existing
  row: `confirm_window_ms` (`CHECK` 2000–60000, default 5000), `count_from`
  (`press` or `started`, default `press`: the owner's decision, so an
  upgraded profile counts from the press, reversing D10) and
  `verify_gesture` (`longPress` or `doubleClick`, default `longPress`).
  Additive: no session, interval, review or transition is rewritten, and a
  session active during the upgrade keeps the intervals it has.
  `approval_ttl_seconds` and its `CHECK (60–86400)` stay so a backup and
  older apps read and write what they did, but nothing reads the value any
  more (the confirmation window replaced it); rebuilding the table only to
  drop the check would rewrite every row for nothing. Tested on a schema
  20 fixture written by 0.20's code
  (`crates/deckpilot-storage/tests/upgrade_work_sessions_from_schema_20.rs`):
  the upgrade, the defaults, the unchanged sessions, the active session
  finishing inside the new window, and the restore from the backup.
- **A failed start no longer aborts**: since 0.21 a session whose start
  fails stays `working` with its notice; `aborted` rows are history of
  earlier releases and read as before (*Did not start (before 0.21)*).
- **IPC protocol 27** (capability `workSessionConfirmation`,
  `crates/deckpilot-ipc/src/work_session.rs`): the settings gain
  `confirmWindowMs`, `countFrom` and `verifyGesture`, the snapshot
  `counting`, `confirmation`, `completed` and `waiting`. No request or
  event is added. A `saveWorkSessionSettings` that sets any of the three
  needs protocol 27 (`Request::since_protocol`): the client refuses it
  locally with a protocol 26 agent (the app explains that the agent must be
  restarted, `workSessionSettingNeedsNewerAgent`) and the agent refuses it
  from a protocol 26 connection, so a setting is never dropped silently. A
  save without them (a 0.20 app) keeps the stored values. A client of
  protocol 26 receives the settings and the snapshot without the new
  fields (`Response::for_protocol`, `AgentEvent::for_protocol`), so what it
  reads is exactly what 0.20 sent. The app shows the confirmation window
  settings only when the agent's settings answer carries them, and the
  approval lifetime otherwise. What a 0.20 app cannot interpret it shows
  as before: it derives the running timer from the state, so with
  `countFrom: press` it shows the time of a session in `starting` as
  standing still until the start ends, and a session whose start failed
  appears as `working` with its notice (no longer `aborted`).
- **Layouts**: a work session key's rules may name the key states
  `failed`, `expired`, `completed` and the operations `status`, `retry`,
  `acknowledge`; rules written before keep their meaning (a refined state
  follows its parent's rules). Layouts are stored in the shared tables
  (since document version 6), which 0.20.x cannot open at schema 21, so the
  profile **document version stays 6** and the layout items keep version 1.
  An **export** whose layouts use one of the new names is **payload
  version 9** (`payload::uses_workday_rules`); 0.20.x reads at most 8 and
  refuses it with "the export uses format version 9" instead of failing on
  the rules. Every other export keeps its version (8 and older still
  import).

0.22.2 is a patch release of 0.22.1 with no migration: IPC protocol 28,
configuration database schema 22 and plugin store schema 7, export
payload 10 and the workflow file of format 1, all unchanged. Plugin API
1.15, unchanged. Its other changes (CHANGELOG; among them Wasmtime 50.0.5
in the plugin runtime, serde_json 1.0.157 and serde 1.0.230 in the app,
the agent and the plugin runtime) touch no format. It bundles the dependency-only security rebuilds of all
eleven official plugins (knittingcode/deckpilot-plugins#129: `serde_json`
1.0.157 for RUSTSEC-2026-0649, -0650 and -0659, `serde` 1.0.230 for the
yanked 1.0.229): Docker 0.1.2, Git 0.1.2, GitHub 0.2.2, GitLab 0.1.3, Jira
0.1.3, Key Effects 0.1.1, Notifications 0.1.3, Projects 0.3.1, Scripts
0.1.1, Workflows 0.1.2 and Workspace 0.1.2, each from its signed release
(tag `deckpilot.<name>--v<version>`, `plugins/first-party/artifacts.json`).
Same ids, classes, permissions, constructs, `engines` (plugin API 1.15
covers every one) and contract files but the `version` line; only the
modules' bytes differ. The six privileged ones are admitted by their
reviewed policy entries (#735), whose reviewed files are now their
contracts. An installed copy follows the app at the next start like any
newer bundled release (`Seeded::Updated`): enabled plugins stay enabled
with their grants as the user decided them, nothing new is asked for, a
plugin the user turned off or removed stays so. No IPC, schema, export,
workflow file or plugin API change comes with them; going back to 0.22.1
keeps the newer copy (a bundled version is never replaced by a lower one)
and needs no restore.

0.22.1 is a patch release of 0.22.0 with no migration: IPC protocol 28,
configuration database schema 22 and plugin store schema 7, export
payload 10 and the workflow file of format 1, all unchanged. Plugin API
1.15, unchanged. The bundled plugins are the ten of 0.22.0, same ids,
versions and bytes, and Key Effects 0.1.0 (`deckpilot.key-effects`, class
`default`), now bundled from its signed release and seeded disabled until
the user consents (below, "Plugin API 1.15 is provided since 0.22.0";
`plugins/first-party/released-pins.json`). Its other changes (a failed
registry request for a plugin's details is retried once; the menu bar
menu is rebuilt only when it changes) touch no format, and going back to
0.22.0 needs no restore.

0.22.0 (key effects, [key-effects.md](key-effects.md); the workflow
trigger context; Run in terminal's wait mode) moves the configuration
database from schema 21 to 22 after its encrypted backup
(`backups/deckpilot-schema21-*.db`), the IPC protocol to 28 and the export
payload to 10 (only for an export that carries key effect profiles); the
plugin store stays at schema 7 and the workflow file at format 1. The
agent provides plugin API 1.15 (below, "Plugin API 1.15 is provided since
0.22.0"). The bundled plugins are the ten of 0.21.0, same ids, versions
and bytes (`plugins/first-party/released-pins.json`); `deckpilot.key-effects`
is official (`BUNDLED_PLUGIN_IDS`, `OFFICIAL_AHEAD_OF_BUNDLE`) but not
bundled yet, so no build pins, seeds or lists it (bundled in 0.22.1).
Terminal sessions stay off on Windows (`WINDOWS_SESSIONS_RELEASED` is
`false`). The migration is forward-only: a 0.21.x agent refuses the
upgraded database with `UnsupportedSchema` and changes nothing, and the
way back to 0.21.x is restoring that backup. The details:

In 0.22.0, the **workflow trigger context**
([variables.md §2.10](variables.md#210-trigger-context)) raises the IPC
protocol to **28**, with no schema, export payload, workflow file or plugin
API change.

- **IPC protocol 28** (capability `triggerContext`): catalogs list the
  runtime-only core variables `workflow.trigger.type`, `….gesture`,
  `….key.id`, `….key.index`, `….device.id`, `….device.model`,
  `….page.id`, `….layout.id` and `….profile.id`, and a reference may be
  missing with the new reason `noTriggerKey`. No request or event is added.
  A client of protocol 27 (a 0.21 app) cannot parse those references (its
  `VariableRef` grammar is closed), so a catalog sent to it leaves them out
  and still decodes, a preview of one is `invalid` as 0.21's agent answered,
  and `noTriggerKey` is `noValue` (`Response::for_protocol`; tested in
  `the_trigger_context_needs_protocol_28`).
- **Older catalogs, fixed for protocol 26 too** (#640): before this fix a
  client of protocol 25 or older received the entries `workflow.state` and
  `workflow.revision` (grammar revision 3, protocol 26), which its grammar
  cannot parse. The same filter now leaves them out for such a client
  (`SystemVariable::since_protocol`), and a preview of `workflow.state`,
  `workflow.revision` or a `workflow.vars.<key>` spelling is `invalid`, as
  a protocol 25 agent answered. Clients of 26 and 27 are unchanged.
  Tested in `the_run_state_and_revision_need_protocol_26` (IPC) and
  `older_clients_get_only_the_references_they_can_parse` (agent, clients
  of 25, 26 and 27).
- **Paused runs** store what started them in `WaitingMeta.trigger` (the
  JSON `meta` column, no migration). A row a 0.21 agent wrote has none and
  continues with the kind its record says, without a key; a value this
  version cannot read is treated as absent, never as a reason to lose the
  run; a 0.21 agent reading a newer row ignores the field.
- **Configurations** that use the new references only inside a `{{ … }}`
  template load in 0.21, where the reference does not parse and the step
  fails as with any unknown reference. Every other use is a typed
  `VariableRef` that 0.21's grammar rejects: an action's whole-value
  parameter (`ParameterValue::Reference`, `{"type": "reference"}`), a
  whole-value variable mapping (`{"type": "variable"}`), a condition side (`Operand::Reference` in
  Compare or Is empty) and a decision's options source
  (`ChoiceSource::Variable`). A profile holding one cannot be loaded by
  0.21 or older after a downgrade, and their importers refuse a workflow
  file or export that holds one, although the payload version is
  unchanged (the same holds for `workflow.state` and `workflow.revision`
  in releases before 0.19). Nothing is rewritten.
- **Behaviour change**: `system.device.current.id` now has a value in a
  workflow a key started (the key's device); before, a step that needed it
  failed as missing.

In 0.22.0, **key effect profiles**
([key-effects.md](key-effects.md#effect-profiles)) take database schema
**22** and export payload **10**, and extend protocol **28** (0.22.0 is the first
release with 28) with the capability `keyEffects`. The profiles change no
plugin API; plugin key effects are plugin API 1.15 (below).

- **Schema 22** (`key_effect_profiles::SCHEMA`): one new, empty table
  `key_effect_profiles` (id, name, the effects as JSON, revision, times).
  Additive: nothing is rewritten. The upgrade runs after the encrypted
  backup like every migration; a 0.21 agent refuses the upgraded database
  with `UnsupportedSchema` and changes nothing, and the way back is
  restoring that backup (it has no profiles; actions that name a custom
  profile then show no effect, since a missing profile resolves to none).
  Tested from a schema 21 store (`a_schema_21_store_upgrades_to_22`) and
  on every fixture of `upgrade_tests.rs` (the table is added, empty).
  Built-in profiles (`builtin:terminal-status`) are never stored.
- **Export payload 10**: an export whose configuration uses one of the
  user's profiles (an action's `keyFeedback`, a workflow's key effect
  action) carries it in `keyEffectProfiles`; an export of everything
  carries all of them. 0.21 reads at most 9 and refuses the file ("the
  export uses format version 10") instead of importing actions that name
  profiles it does not have. Every other export keeps its version, and
  exports of version 9 and older import unchanged
  (`crates/deckpilot-portability/tests/key_effect_profiles.rs`). An import
  validates every profile with the engine's bounds, adds those whose id no
  profile here has (`Name (2)` … when the name is taken) and keeps a local
  one with the same id; one whose new profiles would not fit (100 at most)
  is refused before anything is written.
- **IPC protocol 28, capability `keyEffects`**
  (`crates/deckpilot-ipc/src/key_effects.rs`): `listEffectProfiles`,
  `saveEffectProfile{profile, expectedRevision}`, `deleteEffectProfile{id}`
  (reasons `effectProfile.<code>`: `nameTaken`, `revision`, `inUse`,
  `builtin`, `limit`, `unknown`, `invalidEffect`, …) and
  `watchKeyEffects{device, layout, page}` (desktop clients only) with
  `keyEffects` messages to the connection that watches. A client of
  protocol 27 never sends the requests (refused locally,
  `ClientError::Unsupported`, and by the agent from such a connection) and
  never receives the message; everything it receives decodes as before
  (`key_effects_need_protocol_28`, agent test
  `profiles_are_managed_through_the_agent`). The 0.21 app shows no Key
  effects page and no effects in the editor.

0.22.0 adds the `terminal.run` parameter `completion` (`launch` or
`wait`, [terminal.md](terminal.md#execution-result-and-wait-mode)) and new
outputs, with no protocol, schema or format change. An action saved
without the parameter, as every action before, loads and runs unchanged
(launch). **0.21.0 and older refuse an action that has the parameter**:
parameter validation refuses an unknown parameter, so after a downgrade,
or in an export imported into an older version, such an action is reported
as invalid and runs nothing. The editor writes the parameter only when
`wait` is chosen (`launch` means the same as no parameter and is never
written), so an action saved in the new version without wait stays
readable by older versions.
Paused runs: the agent now answers a waiting terminal session with
`sessionFinished`; a stored paused run carries no answer, so the run
snapshot (version 3) is unchanged, and `sessionEnded` from an older agent
is still accepted. Neither answer is accepted from the app.
Key effects actions ([key-effects.md](key-effects.md)), with no protocol,
schema or format change: the new module `key-effects` (action types
`key-effects.set` and `key-effects.clear`) and the `terminal.run`
parameter `keyFeedback`. Absent `keyFeedback` is off, so every existing
action loads and runs unchanged; the editor writes it only when the user
ticks *Show the status on the key that started it*, never for a new action
by itself. **0.21.0 and older refuse** an action that has `keyFeedback`
(unknown parameter) and do not know the two new action types (reported as
unavailable; nothing runs, nothing is rewritten). Effects are never
stored. An older app lists the new action types like any other, from the
agent's module list, and edits `keyFeedback` as a plain text field. Both
modules declare the new module capability `key-effects` (*Show temporary
effects on keys*), which gates the effects and nothing else; it is not a
plugin permission and nothing stores it. An app lists the capabilities of
the modules it was built with; one that does not know a capability shows
its id.

0.17.0 also adds, without a protocol or schema change, the plugin runtime
feature `bundledCatalog` (like `storefront`, gated by the feature, not by a
protocol). `listBundledPlugins` lists every plugin the agent pins with its
lifecycle state on this computer (`available`, `enabled`, `disabled`,
`migrationPending`, `incompatible`, `held`; an unknown status of a newer
agent reads as `unknown`) and its catalog entry from the verified bundled
manifest; `installBundledPlugin` installs DeckPilot's own copy of a bundled
plugin that is not installed, of either class, verified against the pins
compiled into the agent, with the low-tier permissions only. Both are
protocol 10 requests that the app sends only to an agent listing the
feature; an older agent never receives them, and the app then lists only
the bundled plugins that are installed, as before. Nothing an older app or
agent sends or receives changes; the install uses the store's existing
install and tombstone records (`plugins.db` schema unchanged), and a
module migration that becomes eligible later keeps the installed copy
([module-migration.md §4.3](marketplace/module-migration.md#43-bundled-classes)).

Schema
14: projects get their repositories (`docs/data-model.md`,
"Repositories"). The migration is additive. It adds two columns to
`projects` and stores, for every project with the `repository` role, the
repository that role stands for. Roles, resources and folder bindings are
not rewritten. As every upgrade, it runs after an encrypted backup next to
the database (`backups/deckpilot-schema13-*.db`). **0.15.x and older
refuse a schema 14 database** with `UnsupportedSchema` (found 14,
supported 13) and change nothing. The way back to 0.15.x is that
pre-migration backup: restore it in place of `deckpilot.db`, without its
`-wal` and `-shm` files. Changes made after the upgrade are not in the
backup. Exports with repositories other than the one the role stands for
are payload version 5, which 0.14.x refuses; other exports keep their
version.

IPC protocol 19 adds Calls (capability `calls`,
`docs/calls.md`): `getCallsStatus`, `setCallsOverlay`,
`restoreCallsLayout`, `setCallsBackToWork` and the `callsChanged` event.
Each managed layout in the status carries its call pages (`pages`) and its
*Back to work* settings (`back`, absent when the layout has no such key);
both are optional fields that read as none when missing. Older clients never send
these requests: they are refused locally and by the agent. Older clients
receive no `callsChanged` events, and an older agent leaves the app's Calls
settings hidden. Only desktop clients receive `callsChanged`; that is
hygiene, since the IPC token is the access boundary. Protocol 18, the
step before it, is structured variables.

Then schema 15: the managed layouts of the Calls
plugin (`docs/calls.md`, "Managed layouts"). The migration is additive: one
new, empty table (`managed_layouts`); no layout is adopted or rewritten and
no other table changes. It runs after the same encrypted backup
(`backups/deckpilot-schema14-*.db`, or `-schema13-` when 14 and 15 run in
one upgrade). **0.15.x and older refuse a schema 15 database** with
`UnsupportedSchema` (found 15, supported 13), and a build of schema 14 does
too (supported 14); they change nothing. The way back is the pre-migration
backup, as above: restore it in place of `deckpilot.db`, without its `-wal`
and `-shm` files.

Then schema **16**, after 15: the scripts of a profile (`docs/data-model.md`, "Scripts"). The
migration is additive, two new, empty tables: `scripts` (portable, with its
profile) and `script_trust` (machine-local: the trusted source hash and the
script's grants, never exported). Nothing existing is rewritten. It runs
after an encrypted backup (`backups/deckpilot-schema15-*.db`, or the
older schema's when 15 and 16 run in one upgrade). **Older builds refuse a
schema 16 database** with `UnsupportedSchema` and change nothing; the way
back is that backup, as above. Exports with scripts are payload version 6,
which older builds refuse ("format version 6"); exports without scripts
keep their version. An export never holds whether a script is trusted
nor its grants, and an imported script arrives untrusted.

0.14.0 speaks protocol 17 and changes no schema: database schema 13,
plugin API 1.9, plugin store schema 6, and the same nine bundled plugins
(same versions and bytes) as 0.13.0. Protocol 17 adds two capabilities:
`displayTemplates` (variables in key titles: `listDisplayVariables` and
`resolveDisplayTemplates`) and `keyLabels` (key labels in layouts and
faces, optional fields older peers ignore). With a protocol 16 agent the
app shows titles resolved by the core alone (the older placeholders) and
the device draws no labels; a protocol 16 app with a 0.14.0 agent works as
before, and its keys show resolved titles. The stored data an older
version may meet: titles with references of up to 160 characters (0.12
and 0.13 refuse to save them until they are shortened), labels (an older
agent ignores them, an older app drops them when it saves the layout),
exports with labels as payload version 4 (older versions refuse them),
actions saved before they are configured (an older app refuses edits to
them), and the new action type `system.close-app` (kept as unavailable by
older versions). Workflow references, the guarded delete and the new
faces change no stored data.

0.15.0 changes neither the protocol nor a schema: IPC protocol 17,
database schema 13, plugin API 1.9, plugin store schema 6, export payload
versions unchanged (4 with labels), and the same nine bundled plugins
(same versions and bytes) as 0.14.0. The live preview's navigation gains
the optional `folderCountdown` (the Automatic exit countdown the Back key
shows), which a 0.14.0 app ignores and a 0.14.0 agent never sends (the
editor's Canvas then draws the Back key without it). A folder's existing
`autoReturn` keeps its stored form; what changes is when the agent
follows it: a 0.15.0 agent leaves the folder once the run its key started
is over, an older agent when the key is handled. The missing-plugin face,
the Marketplace and the moved settings pages change no stored data.

Before it, protocol 16: the Device Editor's live preview
([editor-navigation-and-simulation.md](editor-navigation-and-simulation.md#3-live-preview-and-navigation-sync)).
Protocol 16 adds the `livePreview` capability: `beginLivePreview`,
`applyLivePreview`, `navigateLivePreview` and `endLivePreview`, with which
the app's editor has one device show and run its unsaved layout (kept in
the agent's memory only, never saved) and the two follow each other's
navigation; `livePreview` messages go only to the connection that owns the
session. `inspectMockDevice` reports a simulated device's frames and
navigation and, like `simulateInput`, is refused without mock devices.
`DeviceInfo` carries the optional `pageId`, which older apps ignore. The
client never sends the new requests to an agent below protocol 16 (refused
locally with `Unsupported`), and the agent refuses them from a connection of
an older protocol; the app then says that changes reach the device when
saved, as before. Nothing an older app or agent sends or receives changes,
and no schema changes.

Before it, protocol 15: restoring DeckPilot's own plugins.
Protocol 15 adds the `restoreBundled` capability (and the plugin runtime
feature `restoreBundled`): the `restoreBundledPlugin` request installs a
bundled first-party plugin the user uninstalled again from the
application bundle, verified against the pins compiled into the agent (the
user's tombstone is cleared), or reinstalls one whose installed copy is
broken, and answers the plugin's details; `listKnownPlugins` marks the
removed plugins the agent can restore with the optional `restorable`,
which older apps ignore. The client never sends the request to an agent
below protocol 15 (a raw request is refused locally with `Unsupported`,
which the app reports as `agentTooOld`), and the agent refuses it from a
connection of an older protocol. Nothing an older app or agent sends or
receives changes, and no schema changes: the restore uses the store's
existing install, uninstall and tombstone records.

Before it, protocol 14 and plugin API 1.7: the Device
Editor's interactive preview
([editor-navigation-and-simulation.md](editor-navigation-and-simulation.md)).
Protocol 14 adds the `simulateInput` capability: the `simulatePress`
request, with which the app presses a control of a connected device through
the agent's own gesture engine and dispatch (answered `simulatedPress`).
The client never sends it to an agent below protocol 14 (a raw request is
refused locally with `Unsupported`, which the app reports as the refusal
`unsupported`), and the agent refuses it from a connection of an older
protocol; nothing an older app or agent sends or receives changes. The
older, mock-only `simulateInput` request is unchanged. Workflows a
simulated press starts are recorded with the execution trigger `simulated`
and the workflow cause `simulated`, which older readers see as `other`
(both enums have a catch-all). Action types may carry the optional
`editorNavigation` and preview faces the optional `navigation`, fields older
apps ignore; neither needs the new protocol. Plugin API 1.7 adds the
manifest's `contributes.actions[].editorNavigation` (no ABI or SDK
change): a manifest with it needs `^1.7` (the validator refuses it below),
so an agent of plugin API 1.6 reports such a version `incompatible`;
manifests without it are unchanged.

Key labels (0.14.0): a key's appearance may carry `labels`, an optional
list that older agents ignore (the key draws without them) and an older app
drops when it saves the layout; no document version or migration. Exports
that contain labels are written as payload version 4, which older versions
refuse rather than import without labels; exports without labels keep
version 2 or 3. IPC: the capability `keyLabels` (protocol 17, with
`displayTemplates`); key faces carry `labels` and previews `labelBoxes` only
when a key has labels ([key-text.md](key-text.md#labels)).

Key title appearance (0.10.0): a key's appearance may carry
`fontFamily`, `bold`, `italic` and `underline`, optional fields that older
agents and apps ignore (an older app drops them when it saves the layout);
no document version, migration or IPC protocol change. Action types may
carry the optional `title` (older apps ignore it). Plugin API 1.8 adds the
manifest's `contributes.actions[].title` and `contributes.visualAssets`
(no ABI or SDK change): a manifest with either needs `^1.8`, so an agent of
plugin API 1.7 reports such a version `incompatible`; manifests without
them are unchanged ([key-text.md](key-text.md#plugin-titles),
[marketplace/sdk/manifest.md](marketplace/sdk/manifest.md#contributesvisualassets)).

Shared visual assets (0.10.0,
[key-text.md](key-text.md#icons-and-backgrounds)): a key's `icon.id` may be
a library asset id (`deckpilot.<name>`, `<plugin>.<id>`) besides a profile
image's UUID, and its `background` may be `asset:<ref>` besides `#rrggbb`
and `transparent`. Stored values of before read unchanged; no document
version and no migration. An older app or agent refuses a layout that uses
one of the new values (as for any unknown value), so such layouts need this
version on both sides. No IPC protocol change (it stays 16): plugin
summaries carry the optional `visualAssets` (older apps ignore it), and
`getPluginIcon` the optional `asset`, which the app sends only to an agent
whose plugin runtime lists the feature `visualAssets` (an older agent would
answer with the plugin's own icon).

Plugin API 1.9 (0.10.0,
[marketplace/module-migration.md §7](marketplace/module-migration.md#plugin-api-19-security-reviews-2026-11-20)):
additive. The manifest kinds `tools`, `resources`, `projectContext` and
`hostViews`, `openUrl.fromParams`, `resource` parameters, the view kinds
`workflows` and `projects`, and `contributes.statusItems` and
`contributes.dashboardCards` validate only with `^1.9` and only for a
first-party plugin shipped inside the app; every other manifest is refused
them, and a `^1.8` manifest without them validates exactly as before. The
capability operations `resource.resolve`, `resource.open`, `tool.run`,
`url.openParam`, `project.current`, `project.list`, `project.select`,
`project.cycle` and `profile.read` are compatible additions within ABI 1
(a guest that does not use them never sends them; an older agent refuses
them as unknown). This agent reports plugin API 1.9 and carries out all of
them; an agent of 1.8 reports a `^1.9` version `incompatible`. The SDK's
`LATEST_API_LEVEL` is 1.9. An older app ignores a navigation entry of an
unknown view kind. A manifest action's `node.changesContext` (a first-party
plugin with `projectContext.select` only) is another `^1.9` field that an
older agent refuses as unknown; a `resource.resolve` role is the user's
role name (up to 1,024 characters, not blank), no longer a parameter key.
No IPC protocol or document change.

Plugin API 1.10 (0.16.0,
[gestures-and-work-session.md §3.4](gestures-and-work-session.md#34-gesture-presets)):
additive. `contributes.gesturePresets` validates only with `^1.10`; a
`^1.9` manifest without it validates exactly as before, and an agent of
1.9 (0.15.0 and older) reports a `^1.10` version `incompatible`. Presets
are data only: no capability operation, ABI or permission is added, and
nothing of a preset is stored, so no document, schema or migration
changes. `ModuleInfo.gesturePresets` and `PluginSummary.gesturePresets`
are optional fields, left out when empty, that an older app ignores; an
older agent sends neither, and the app then lists no presets. No IPC
protocol change. The SDK's `GESTURE_PRESETS_API_LEVEL` is 1.10 (nothing
for the guest).

Plugin API 1.11 (0.16.0, [action-contexts.md](action-contexts.md#plugin-actions)):
additive. `contributes.actions[].contexts` validates only with `^1.11`;
a manifest without it validates exactly as before and its actions keep
all five contexts. An agent of 1.10 or older reports a `^1.11` version
`incompatible`. The declaration reaches the app inside the action type
(`ActionType.contexts`, the optional field 0.14.0's built-in contexts
already use), so there is no IPC protocol, schema or
document change; contexts stay advisory (reported on save, warned on
run, never refused). The SDK's `LATEST_API_LEVEL` is 1.11
(`ACTION_CONTEXTS_API_LEVEL`, `Action::contexts`).

Plugin API 1.12 (0.17.0; 0.16.0 does not provide it, [variables.md §2.8](variables.md#28-structured-values-and-member-access)):
additive. Structured variable types (`valueType` `{"type": "object",
"shape": "repository"}` and `{"type": "map", "of": "repository"}`) and the
host sources `host:project.repositories` and `host:project.repository`
validate only with `^1.12`, only with exactly their source's type, only for
a bundled first-party plugin with `projectContext` (privileged constructs,
so the reviewed privileged policy must list them before a plugin may use
them), and a structured type only with a host source. A `^1.9` manifest
without them validates exactly as before. The agent's `PLUGIN_API` is
1.12 (raised once the host side, its compatibility tests and the reviewed
policy entry were complete; an agent of 1.11 reports a `^1.12` version
`incompatible`). DeckPilot 0.17.0 bundles Projects 0.2.0, its signed
release from `knittingcode/deckpilot-plugins`; an installed 0.1.1 is
updated to it at the next start as every bundled copy is (its grants kept;
0.2.0 declares no new permission). 0.18.0 bundles 0.3.0 (plugin API
1.13, below). The
host side: the agent's host sources build the values
(`apps/agent/src/plugins/variables.rs`), and
`apps/agent/tests/plugins_projects_repositories.rs` runs the bundled
release and, through the test-only `DECKPILOT_TEST_PLUGIN_API` (feature
`test-hooks`, never in a release build), checks that an agent of 1.11 never
installs it: seeding, bundled updates, migrations, restores and the user's
install all refuse a bundled copy that needs a plugin API the agent does
not provide. The reviewed privileged policy lists Projects 0.2.0 next to
0.1.1 (one entry per reviewed version), with the two host sources as its
only new constructs.
Scalar references, templates and stored `{{ … }}` texts resolve exactly as
before; text of 7 to 9 segments under a module or plugin root, which was not
a reference, now parses as a member reference and resolves as unknown. No
database, document or export change.

Plugin API 1.13 (0.18.0; 0.17.0 provides 1.12): the capability
operation `repository.open` (`plugins/runtime/crates/abi/src/privileged.rs`,
[capabilities.md](marketplace/sdk/capabilities.md#plugin-api-19-resources-tools-and-the-project-context)),
which opens a repository of a project in the IDE the user chose for it
(the repository's IDE settings, else the project's default, else the
system's handler; the repository IDE settings of schema 18, below).
Additive within ABI 1: a guest that does not use it never sends it, and
an older host or agent answers `unsupported-op`. Nothing new is declared
in a manifest and nothing new is granted: it rides on the existing
`resources` permission with `open` (high tier, `resources:open`), and
only for a manifest of `^1.13` or later (the agent passes the broker
`repositories` with `open` for such a manifest only, so a `^1.12` plugin
holding `resources:open` is refused); only in runs the user started,
within `resource.open`'s rate and per-invocation count. The request
names the project (optional, a project of the active profile) and the
repository by key, looked up in that project only, or by id; never a
path, a program or an argument, and the answer carries ids, keys, names
and the IDE's kind only. The agent's `PLUGIN_API` is 1.13, so a `^1.13`
plugin installs; an agent of 1.12 reports it `incompatible`. The plugin
API levels are raised one at a time: the Scripts plugin's constructs,
defined at 1.13 until then, move unchanged to 1.14 next to connections,
and 1.14 is provided by 0.20.0 (below). DeckPilot bundles Projects 0.3.0, its signed
release from `knittingcode/deckpilot-plugins`
(`plugins/first-party/artifacts.json`; the contract
`plugins/first-party/contracts/deckpilot.projects/` is its files), still
of class `migration`. On a fresh computer nothing installs it: the catalog
lists it as available and the user installs it. When the data already
uses projects, its migration installs the bundled copy disabled, waiting
for the user's consent to its high-tier permissions; it is never enabled
without that consent. Its new action `open-repository` calls
`repository.open`; its only change in permissions widens `resources`
with `open` (high tier). An installed 0.2.0 follows the app at the next
start: 0.3.0 is active with exactly the grants given before (nothing
granted by the update), enabled if it was enabled and off if the user
turned it off; its switching actions, the Projects view and its variables
keep working, and `resources:open` is listed as not granted until the
user allows it, which grants exactly that permission; until then
`open-repository` is refused `not-permitted` by the broker. The plugin
store applies a bundled update without consent only when it declares
what the active version declares or, besides, only widens a permission
the user granted (an explicitly listed sub-grant, today only
`resources:open` of a granted `resources`; never a key split on `:`;
`apply_bundled_update_unchanged`), for bundled copies
following the app only, never a downgrade, a marketplace or a sideloaded
copy, with the signature and file checks unchanged; the widened scope gets
a not-granted row (`bundled-update:widening-pending`, reported as not
granted) that lets the copy run without it. Revoking such a sub-grant
later works the same way: the plugin keeps running with the narrower
grant, and only what needs the revoked scope is refused. A new kind of permission, a new required permission, a
changed scope or a widening of a permission the user did not grant stays
staged for the user's approval. `apps/agent/tests/projects_acceptance.rs` runs the
owner's PLG/FRG/Shared scenario through the real agent and host, with the
bundled 0.3.0 (open, next and previous, a restart, its view and variables
off and on again) and with a test fixture for the refusals
(`plugins/first-party/test-fixtures/projects-open`). The reviewed
privileged policy lists Projects 0.3.0 next to 0.1.1 and 0.2.0; its only
change is `resources` with `open`. No IPC protocol, database, document or
export change.

IPC protocol 23 (0.17.0): interactive terminal sessions
(capability `terminal`, [terminal.md](terminal.md); macOS and Linux only:
on Windows the agent refuses every start with `terminal.unavailable` and
its `terminal` module is unsupported, until the build switch
`WINDOWS_SESSIONS_RELEASED` is turned on after the physical Windows 11
checks of release-validation.md §4f): `startTerminal`,
`listTerminals`, `attachTerminal`, `detachTerminal`, `terminalInput`,
`terminalSecureInput`, `resizeTerminal`, `interruptTerminal`,
`terminateTerminal`, `closeTerminal` and `resolveTerminalProgram`, the
`terminal` messages an
attached connection receives (output as base64 chunks of at most 16 KiB,
then the exit) and the `terminalsChanged` event. Only desktop clients use
them. A client of protocol 22 or older never sends the requests (refused
locally, `ClientError::Unsupported`; the agent refuses them from such a
connection with `unsupported`) and receives neither the messages nor the
event, so nothing it sees changes; an app of 23 with an older agent shows
no Terminals. The built-in modules gain `terminal` (action `terminal.run`,
settings `allowSessions` and `executableAllowList`, machine-specific): an
older version keeps a
`terminal.run` key as unavailable (an unknown action type) and an older
import ignores the module's settings, which are never exported anyway.
The agent also writes `<log dir>/terminal-audit.jsonl`, which older
versions do not read. No
schema, document or export change: sessions live in the agent's memory
only.

0.19.1 (still IPC protocol 26, no schema or export change): the
`terminal` module gains the setting `variableShellAllowList` (one
absolute path per line, empty by default, machine-specific: never
exported or imported). It is stored with the module's other settings, so
no migration; an older agent ignores it when it reads the settings
("ignoring unknown setting"), and keeps refusing values of variables into
every shell, which is the safe direction. `terminal.run` refuses, before
anything starts, text saved as it is that holds a well-formed reference
(`terminal-literal-reference`), values of sensitive variables
(`terminal-sensitive-value`) and, for an opted-in shell, empty values
(`terminal-empty-value`): new error codes of an existing action, no new
request. In one-per-line parameters the spaces written around a reference
alone on its line are no longer part of the item. The app saves a reference typed into a text or list
parameter as a template (`ParameterValue::Template`), which every agent
since project variables (0.19.0) resolves for list parameters as well.

IPC protocol 26 (0.19.0): decision workflows (capability `decisionWorkflows`,
`crates/deckpilot-ipc/src/workflows.rs`): `listWorkflowRevisions`,
`getWorkflowRevision`, `saveWorkflowDraft`, `publishWorkflowDraft`,
`discardWorkflowDraft`, `restoreWorkflowRevision`, `setWorkflowEnabled`,
`startWorkflowTest`, `rewindInteraction`, `getRunTranscript`,
`exportWorkflowFile` and `importWorkflowFile` (desktop clients only),
a paused run's `back` target, `terminalSessions` and
`terminalSessionId` (Interactive Terminal; its interaction is hidden from
older clients like the other decision kinds), the interactions of decision nodes (dynamic choices,
consent to run a program, failures, interrupted steps, events to wait for,
date and time answers), the trigger `test`, and a run summary's
`revision`, `businessState` and `test`. A client of protocol 25 or older
never sends the requests (refused locally, and by the agent from such a
connection), receives a paused run without the interactions it cannot
show, flagged `unsupported` so that it can still cancel it, sees the
trigger `test` as `other`, and gets no revision, business state or test
flag (`Response::for_protocol`, and the execution events,
`AgentEvent::for_protocol`). An app of 26 with an agent of 25 offers
none of these. Tested by `protocol_25_client_sees_v24_v25_interactions_only`
and `the_requests_and_the_capability_are_protocol_26`. The references
`workflow.state`, `workflow.revision` and `workflow.vars.<key>` are new in
26 as well; until the fix for #640 (0.22.0) a client of 25 or older
received the first two in catalogs it cannot parse.

IPC protocol 25 (0.19.0, with 26): project variables
(`docs/variables.md` §2.9). Catalogs list `projects.current.<key>`; a
value or type may be `argv`; a reference may be missing with
`requiredWithoutValue` or `invalidValue`. A client of
protocol 24 or older receives `argv` as `json` (a value as its JSON
array) and both reasons as `noValue` (`Response::for_protocol`); no
request changes. Paused runs store snapshot **version 2**
(`RunSnapshot::captured`: the project variables, repositories and folders
the run started with); version 1 snapshots still resume (with the values
of when they resume), and an older agent refuses a version 2 snapshot as
"stored by a newer DeckPilot" and does not continue it. Behaviour change
(decision OD-6): a variable's value with a line break no longer fills a
one-item-per-line parameter (`terminal.run`'s `arguments` among them),
shared variables included (`reference-type`). Tested by
`older_clients_see_argv_as_json_and_the_new_reasons_as_no_value`,
`line_breaks_never_reach_a_one_per_line_parameter` (core) and
`apps/agent/tests/project_variables.rs`.

IPC protocol 24 (0.17.0): interactive workflows (capability
`interactiveWorkflows`, `docs/workflow-graphs.md` "Interactive nodes").
New requests `listPendingInteractions`, `answerInteraction` and
`setChecklistItem`, the event `pendingInteractionsChanged` (desktop
clients only, ids only), and the execution state `waiting` for a run
paused at a question, checklist or wait. A client of protocol 23 or older
never sends the requests (refused locally and by the agent), receives no
such event, and sees `waiting` as `running` in `startWorkflow`,
`listExecutions`, `getExecution` and execution events
(`Response::for_protocol`, `AgentEvent::for_protocol`): an older app shows
a paused run as running and can cancel it, but cannot answer it. An app of
24 with an older agent shows no Pending tasks. The requests are refused to
clients that do not declare themselves the configuration app
(`Unauthorized`); that is a policy guard, the IPC token is the access
boundary.

Workflow documents: graphs may hold the node types `question`,
`checklist` and `wait`, and edges the ports `option0`…`option15`. The
graph format stays version 1: every graph an older build saved reads and
runs unchanged, and ports are still stored as the same strings. An older
build cannot read a profile whose workflows use the new nodes (unknown
node type), as for any new node type; exports holding them need a build
that knows them.

Schema **17** (0.17.0), after 16: workflow runs paused at an interactive node
(`workflow_waiting_runs`, `crates/deckpilot-storage/src/waiting_runs.rs`).
The migration is additive: one new, empty table; nothing existing is
rewritten. A row holds the workflow definition the run started with and
its version (SHA-256 of its JSON), the run's snapshot (outputs, contexts,
variables, node reports, what it waits at, checklist ticks), what started
it, and when a Wait is due. Rows are runtime state: never exported,
deleted with their profile and when the run ends. Execution records may now
be in the state `waiting`; they are neither pruned, cleared nor marked
interrupted, and a record left `running` by a run that was continuing from
a pause when the agent stopped goes back to `waiting` on the next start.
It runs after an encrypted backup (`backups/deckpilot-schema16-*.db`, or
the older schema's when several steps run in one upgrade). **Older builds
refuse a schema 17 database** with `UnsupportedSchema` and change nothing.
**Rollback** is the pre-migration backup, as above; it holds no paused
runs, so runs paused after the upgrade are lost with it (their history
records too). Forward migration is tested on every released fixture
(`upgrade_tests.rs`: 0.5.0, 0.6.0, schema 8, 0.8.1, 0.13.0, 0.14.0) and on
a schema 14 store.

Schema **18** (0.18.0), after 17: a project's default IDE (`projects.default_ide`,
JSON such as `{"kind":"phpstorm"}`, `NULL` when the project has none;
`crates/deckpilot-storage/src/repositories.rs`, `DEFAULT_IDE_SCHEMA`). The
migration is additive: one nullable column, no row rewritten. A
repository's `ide`, `workingDirectory` and `commands` are new optional
fields of the `repositories` JSON (schema 14) and need no migration; they
are left out when empty, so every project 0.17.0 stored reads and writes
back the same JSON, and a reader that does not know them ignores them.
Remote URLs typed by hand may now also be `http://` and `git://`. It runs
after an encrypted backup (`backups/deckpilot-schema17-*.db`, or the
older schema's when several steps run in one upgrade). **Older builds
refuse a schema 18 database** with `UnsupportedSchema` and change nothing.
**Rollback** is the pre-migration backup; it holds no default IDEs, and
IDE settings, working directories and commands of repositories saved after
the upgrade are lost with it. Exports keep the payload version: the new
fields are optional; an IDE's `executable` and `args` and a repository's
commands are machine-local, never exported and dropped on import (an
imported file never decides what runs or with which arguments), while the
IDE `kind` and the working directory travel; an older importer ignores
what it does not know. An IDE `kind` this build does not know is kept as
it was and opens like `system`, so a newer kind never makes a profile
unreadable. Tested by
`project_ide_settings_are_stored_and_survive_the_upgrade_to_18`
(`sqlite.rs`), the upgrade tests (every released fixture to 18), and
`ide_kinds_and_working_directories_travel_without_machine_local_fields`,
`an_import_drops_executables_arguments_and_commands_a_file_carries`
(`deckpilot-portability`) and `an_unknown_ide_kind_keeps_the_profile_readable`. The IPC protocol and the plugin API are
unchanged.

Schema **20** (0.19.0), after 19: decision workflows
(`crates/deckpilot-storage/src/workflow_revisions.rs`; data-model.md,
"Storage schema"). Additive: the tables `workflow_revisions` (every
published revision of a workflow, immutable — a trigger refuses an update —
and at most one draft, revision 0) and `workflow_trigger_events` (event
occurrences that already started a workflow, kept one day, decision 6), and
three nullable or defaulted columns of `workflow_waiting_runs` (`revision`,
`phase` `paused`/`running`, `event_source`). The migration publishes
revision 1 of every workflow of every profile, the definition the profile
holds; no profile document is rewritten. It runs after an encrypted backup
named after the schema the database had before the upgrade:
`backups/deckpilot-schema18-*.db` for an upgrade from 0.18.0, which goes
from 18 to 20 in one step (one backup), or `backups/deckpilot-schema19-*.db`
from a schema 19 database. **Older builds refuse a schema 20 database** with
`UnsupportedSchema`. **Rollback** is the pre-migration backup; it holds no
revisions, drafts or remembered event occurrences, and runs that paused on
schema 19 continue as they did before (paused runs of before upgrade as
`paused`, without a revision). Run snapshots are version 3 (versions 1 and 2
still continue). Exports with decision workflows (a graph of format 2,
business states, an icon or a disabled workflow) are **payload version 8**;
any other export keeps its version (7 and older still import), and a release
that reads at most 7 refuses a version 8 file. Revisions, drafts, paused
runs, this computer's command settings (allow-list, *Allow running
commands*) and the commands of Run Command and Interactive Terminal nodes
(program and arguments, machine-local like repository commands) are never
exported. An import removes them again and pauses the triggers of every
imported workflow that has such a node or decision nodes, whatever version
the file declares (decision 9). The legacy `system.run-command` action is
unchanged this release (decision 3): a whole export carries its program
resource key and arguments as before. One workflow travels as a **workflow
file of format 1** (`kind: deckpilot.workflow`,
`crates/deckpilot-portability/src/workflow_file.rs`, IPC
`exportWorkflowFile`/`importWorkflowFile`, at most 48 KiB): no program,
arguments, command line or secret (`requires.commandsToSet` names the nodes
to set again; since 0.22.0 also no value of what a workflow marks
sensitive — a sensitive variable's initial value, a sensitive input's
default or a trigger's fixed value for it, text typed for a sensitive
variable, output or input, a sensitive question's typed default — which
a whole export leaves out too, pausing the triggers of a workflow that
lost such a value; the format stays 1, the value is simply absent, and
files written before still import with their values, #630); an import
gets new ids (or replaces the draft of a workflow the user names), is a draft with its triggers paused, never published or
started; a newer format is refused (`workflowFileFormat`, "update
DeckPilot"). Tested by `schema_20_seeds_revision_one_per_workflow`,
`schema_20_upgrade_from_18_and_19`, the upgrades of the released fixtures,
`payload_7_imports`, `payload_8_only_when_needed`,
`workflow_file_never_names_a_program` and
`apps/agent/tests/decision_workflows.rs`.

Schema **19** (0.19.0, with 20), after 18: project variables
(`crates/deckpilot-storage/src/project_variables.rs`; data-model.md,
"Project variables"). The migration is additive: two new tables
(`project_variables`, `project_variable_values`) and one row, the built-in
`environment` definition; no existing row is read or rewritten. It runs
after an encrypted backup named after the schema the database had before
the upgrade (`backups/deckpilot-schema18-*.db` from 0.18.0, where 19 and
20 run in one upgrade after that one backup; an older schema's name when
more steps run). **Older builds
refuse a schema 19 database** with `UnsupportedSchema` and change nothing.
**Rollback** is the pre-migration backup; it holds no project variables.
Exports with project variables are **payload version 7** (an export
without them keeps its version; 6 and older still import); a release that
reads at most 6 refuses a version 7 file instead of dropping them. `argv`
values and defaults never leave the computer. Tested by
`existing_projects_data_survives_the_upgrade_to_19`,
`project_variables_roundtrip`,
`override_presence_is_the_switch_and_clearing_restores_the_default`
(`project_variables.rs`), the upgrade tests (every released fixture to 19)
and `crates/deckpilot-portability/tests/project_variables.rs`.

The action type `deck.meeting-ended` (*Meeting ended (manual)*) and the
event source `calls.meetingEnded` need no schema, IPC protocol or plugin
API change. A build before them does not know the action type (a key bound
to it is unavailable there) and refuses an event trigger naming the
source; no such build opens this database (schema 19), so neither can
meet them. The de-duplication of an occurrence stays in the agent's
memory: an occurrence reported again after the agent restarted starts the
workflow again (persisting it is planned with the next schema).

IPC protocol 22 (0.16.0): tray status (capability `trayStatus`,
DP-TRAY-01). `AgentStatus.tray` says whether the agent's tray icon is
`shown`, created without a StatusNotifier host on Linux (`noHost`), created
without knowing whether it is shown (`hostUnknown`), could not be created
(`unavailable`), or is off because the agent was started `--headless`
(`disabled`). A client of protocol 21 or older does not receive the field
(`Response::for_protocol`, `AgentEvent::for_protocol`). An app of 22 with an
older agent gets no `tray` and shows no tray notice; an unknown future value
reads as `unknown` and shows none either. No request, schema, document or
export change.

IPC protocol 21 (0.16.0): device states (capability `deviceStates`,
DP-USB-01). `DeviceInfo.availability` says why a device is or is not usable
(connected, not connected, USB present but HID unavailable, permission
denied, unsupported, busy, communication error, reconnecting, unknown), and
the device list also holds devices that are present but were never opened.
A client of protocol 20 or older receives neither: the agent leaves the
field out and drops those devices from `getStatus`, `listDevices` and
`state` events (`Response::for_protocol`, `AgentEvent::for_protocol`), so
its list is exactly what it was. An app of 21 with an older agent gets no
`availability` and shows connected or disconnected as before; an unknown
future value reads as `unknown`. No request, schema, document or export
change.

IPC protocol 20 (0.16.0; 19 is the Calls protocol):
plugin connections (capability `pluginConnections`, plugin API 1.14):
`listPluginConnections`, `createPluginConnection`,
`setPluginConnectionSecret`, `updatePluginConnection`,
`testPluginConnection` and `removePluginConnection`. A client of an older
protocol never sends them (refused locally) and the agent refuses them from
such a connection, so a token never reaches an agent that would not keep
it; nothing older clients receive changes. The plugin store
(`plugins.db`, separate from the configuration database) goes from schema 6
to 7: `plugin_connections` and `plugin_connection_secrets`, additive. An
older agent refuses a schema 7 `plugins.db` with `UnsupportedSchema` before
writing anything and runs without plugins; going back means restoring the
`plugins-schema6-…` backup written before the upgrade. The configuration
database, documents and exports do not change: connections and their
tokens are machine-local and never exported. The agent's `PLUGIN_API`
stays 1.11, so `^1.14` plugins are still reported `incompatible`.
Also in protocol 20, with the plugin runtime feature `legacyImport`:
`importPluginConnection {from, token}` makes the server of the old
`deckpilot.github` or `deckpilot.gitlab` plugin a Git Providers connection
(read-only, `legacy_source` set) and, only with `token`, copies its saved
token into it inside the agent. It is idempotent and all or nothing, and
the old plugin's settings, token and consents are kept unchanged; its keys
and workflows keep running on it. The old plugin's `timeoutSeconds` (20 s
when never changed) is written into Git Providers' setting for that old
plugin's legacy actions (`legacyGithubTimeoutSeconds`,
`legacyGitlabTimeoutSeconds`) in the same transaction, only when the
connection is created (owner decision A9: never silently 20 s). A time
limit that cannot be kept (outside the setting's bounds, or not the default
for a Git Providers without the setting) refuses the import with the
reason `time-limit` and writes nothing; no other answer changes.

Also in protocol 20, with the plugin runtime feature `repositoryRemotes`:
`listRepositoryRemotes {profile, project, repository}` answers the git
remotes of that repository's bound folder (`repositoryRemotes`, at most 16,
URLs without credentials), read by the agent with `git remote -v`; the app
asks only an agent that lists the feature, and sends ids, never a path.

IPC protocol 18 (0.16.0): structured variables (capability
`structuredVariables`). `CatalogEntry.valueType` may be `object` or `map`
with the shape's `members` and, for a map, its keys in the context's
project (`mapKeys`); each structured variable is listed once and the app
composes its member entries (`memberOf`), so a catalog stays within one
message with up to 256 repositories. The title picker's catalog marks a
structured variable listed for its display-safe members only
(`membersOnly`). A preview of a whole structured value is `structured` (a
count, never a member), and the reasons `unknownMember`,
`repositoryNotInProject` and `noDefaultRepository` are new. An agent of 18
answers an older client with structured types as `json` without members
or keys, no members-only entries, a structured preview as `redacted` JSON
and the nearest older reasons
(`Response::for_protocol`); no request changes, so an app of 18 works with
an agent of 17 as before (without repository variables).

Plugin API 1.14 (provided since 0.20.0, below; [scripts-bridge.md](scripts-bridge.md);
defined at 1.13 until 1.13 became `repository.open`, below), the
Scripts host bridge, part 1 of 4: the ABI and the host engine. The
operations `script.*`, `project.repositories`, `fs.*`, `process.run`,
`shell.run` and `shell.available` are compatible additions within ABI 1:
a guest that does not use them never sends them, an older host answers
`unsupported-op`, and this agent's broker still refuses all of them to
every plugin (the `scripts` permission and the executor follow). A
`CallError` may carry the optional `script` detail, which the host keeps
only on those operations' replies, so no existing guest receives it.
`GuestLimits` gains the optional `hostCalls` and `polls`, which the
supervisor sends to its own host only (they ship together); without them
a guest keeps its 256 calls per invocation. One rule changes for every
guest: a reply the host gives itself (a malformed request, a call refused
inside `dp_init` or a state call) no longer resets the continuous-CPU
deadline; such replies are immediate, so no guest that waits on the
agent is affected. No frame cap, IPC protocol, schema, document or
export change, and `PLUGIN_API` stays 1.11.

Part 2 adds the `scripts` permission to the broker (the ceiling, for
`deckpilot.scripts` only) and the agent's executor for the run's own
operations, the projects and the file system. No manifest can declare
`scripts` yet (part 4), and the agent keeps no scripts yet (P7), so
nothing changes for an installed plugin. The agent gains the `cap-std` and
`cap-fs-ext` dependencies (Apache-2.0 WITH LLVM-exception, Apache-2.0 or
MIT). No IPC protocol, schema, document or export change.

Part 3 adds the agent's executor for processes (`process.run`,
`shell.run`, `shell.available`) through the tools runner of `tool.run`;
the runner gains stdin and a stream cap per call, which `tool.run` does
not use. No IPC protocol, schema, document or export change.

Part 4, the manifest at plugin API 1.14: the validator knows the
`scripts` permission (`fs`, `process`, `shell`; high tier), the `script`
parameter kind, the `javascript` language of a `code` parameter, the
`scripts` view (a host view, with `hostViews`), and the runtime
constructs `runtime.limits.continuousMs` (250 to 10,000 ms) and
`runtime.hostCalls` (1 to 4,096). Each needs `^1.14`; all but the
language are privileged (first-party bundled plugins only), and the
permission and the runtime constructs are for `deckpilot.scripts` only,
which cannot also declare `network`, `credentials` or `openUrl`. The
plugin store records the `scripts` grant and the agent passes it to the
broker; the supervisor gives `deckpilot.scripts` its deadline and call
budget (with the poll budget always beside it) and no other plugin a
budget. Both schema copies change alike. The agent's `PLUGIN_API` stays
1.11 (P8 moves it to 1.14), so a `^1.14` plugin is `incompatible` until
then. A `script` parameter had no core kind at first; P7 part 4b added
one (`ParameterKind::Script`, a script id stored as text,
[scripts-bridge.md](scripts-bridge.md)), so the Scripts plugin's `run`
action now converts to an action type (`javascript` code is the core's
text `code` kind). No IPC protocol, database, document or
export change. What raising `PLUGIN_API` to 1.14 still needed is listed in
[scripts-bridge.md](scripts-bridge.md#raising-the-host-to-plugin-api-114-what-remains).

Plugin API 1.14 is provided since 0.20.0: the agent's `PLUGIN_API` is
1.14, raised from 1.13 alone once the host side, the reviewed privileged
policy entry of `deckpilot.scripts`
0.1.0 (#576) and its compatibility tests were complete. A `^1.14`
manifest installs. Its privileged constructs are only for a first-party
plugin shipped inside the app, and a release of one is admitted only as
the reviewed privileged policy lists them: the `scripts` permission, the
`script` parameter kind, the `scripts` view and
`runtime.limits`/`runtime.hostCalls` for `deckpilot.scripts` 0.1.0 alone,
and the connection constructs for no plugin yet (the policy has no entry
with them). `internal` actions, `records` outputs, `recordSchemas` and
parameter `options` are first-party only but not privileged usages, so
the policy does not list them: any plugin shipped inside the app may use
them at `^1.14` (none does yet). To a community plugin 1.14 adds only the
`javascript` language of a `code` parameter. An agent of 1.13 (0.18.0 to
0.19.1) reports a `^1.14` version `incompatible` and never seeds or
installs it. `deckpilot.scripts` is an official plugin from this release
on (`BUNDLED_PLUGIN_IDS`): a registry never serves it and its privileged
kinds come only with a bundled copy. DeckPilot bundles Scripts 0.1.0,
its signed release from `knittingcode/deckpilot-plugins` (tag
`deckpilot.scripts--v0.1.0`, package sha256 `472fe354…7cbdc`, 480,093
bytes, both pinned publisher keys; `plugins/first-party/artifacts.json`),
as Projects 0.2.0 and 0.3.0 were bundled. Its contract
`plugins/first-party/contracts/deckpilot.scripts/` is the release's files
but the module, byte for byte the files the privileged policy reviewed
(they moved there from `publisher/reviewed/`), plus `vendored-c.json`, the
review record of the C code the module links (QuickJS-NG through
`rquickjs`), which the plugin repository's `check-official.py` compares
its `Cargo.lock` with and which no release contains. It is class
`default`: a fresh install and an upgrade seed it **disabled**, with only
its low-tier `hostViews` derived; its high-tier `scripts` permission (files,
programs, shells) waits for the user's consent in the normal dialog, so
nothing of it runs until the user enables it. A user who removes or
turns it off keeps it so (its tombstone). The privileged policy is
unchanged. One host gap the tests found is fixed: the supervisor relayed
at most 256 calls per action even for the one guest with a call budget,
so a Scripts run past 256 calls stopped its host; it now relays up to the
guest's budget (`runtime.hostCalls` plus the poll budget, as the host
clamps them), and the host still answers every call past the budget
itself. `apps/agent/tests/plugins_scripts.rs` runs Scripts 0.1.0 as the
policy reviewed it (the reviewed manifest, LICENSE, locales and icon over
the test fixture `plugins/first-party/test-fixtures/scripts-bridge`, which
sends a script's bridge requests verbatim) through the real agent and
host: enabled with consent at 1.14; reads inside the grant and refusals
outside it; the granted program runs and another program or a shell does
not; an untrusted or missing script is refused at `script.load`; the call
budget and the time limit; a deletion confirmed in the app's dialog with a
single-use token; Stop; and an agent of 1.13 (the test-only
`DECKPILOT_TEST_PLUGIN_API`) refusing it.
`apps/agent/tests/plugins_scripts_released.rs` runs the released 0.1.0 as
the release bundles it, with its own module: a fresh install seeds it
disabled with `scripts` not granted, runs nothing before consent (from
"Try it" or a stored action, also after a restart), refuses enabling it
without consent, and after consent runs a JavaScript script that reads
and writes inside its folder grant and is refused outside it. No IPC
protocol, database, document or export change; the bundled plugins are
those of 0.19.1 and Scripts 0.1.0.

Plugin API 1.15 is provided since 0.22.0: the agent's `PLUGIN_API` is
`KEY_EFFECTS_API` (1.15), raised from 1.14 alone. It adds the `keyEffects`
permission for every publisher, with a `scope` of `trigger` (low tier),
`layout` (medium) or `devices` (high), and the operations `keyEffect.set`
and `keyEffect.clear`, added compatibly within ABI 1
([sdk/key-effects.md](marketplace/sdk/key-effects.md)). The validator
refuses `keyEffects` below `^1.15`; a wider scope in an update needs
consent again. An agent of 1.14 (0.20.x, 0.21.x) reports a `^1.15` version
`incompatible` and never installs it (a package sideloaded there is
refused when its manifest is read). No IPC protocol, database, plugin
store or export change comes with it. Plugin API 1.16 stays defined for
the held Calls plugin and is not provided; 1.17 is reserved for the
Scripts extension namespaces (docs only). `deckpilot.key-effects` is an
official id from 0.22.0 on, ahead of its first signed release. 0.22.1
bundles Key Effects 0.1.0, that signed release from
`knittingcode/deckpilot-plugins` (tag `deckpilot.key-effects--v0.1.0` at
`ff154996`, package sha256 `a9e27ce1…c205e7`, 101,746 bytes, both pinned
publisher keys; `plugins/first-party/artifacts.json`), with its contract
`plugins/first-party/contracts/deckpilot.key-effects/`, and it leaves
`OFFICIAL_AHEAD_OF_BUNDLE`. It is not privileged (no policy entry). It is
class `default`, as the other bundled plugins without a built-in to
migrate (Notifications, Workflows, Scripts): a fresh install and an
upgrade seed it **disabled**, since its only permission, `keyEffects` with
scope `layout`, is medium tier and only the low tier is derived; it waits
for the user's consent in the normal dialog. A user who removes or turns
it off keeps it so (its tombstone).
`apps/agent/tests/plugins_key_effects_released.rs` runs the released 0.1.0
as the release bundles it: seeded disabled with `keyEffects` not granted,
enabling without consent refused, and after consent a key's workflow on a
simulated MK.2 sets its effect on that key, which ends with the run.

The plugin store goes from schema 5 to 6 with the extraction's cut-over
(`docs/marketplace/module-migration.md` §7 X13): an additive
`host_settings` table, after the usual encrypted backup in
`plugins/.backups/` (`plugins-schema5-…`). It holds what the host keeps
for itself and never hands a plugin: the built-in `git` and `docker`
modules' executable, context and time limits that `tool.run` uses
(`tools.git`, `tools.docker`), and the journal's note of the encrypted
`deckpilot-pre-plugin-extraction-…` backup of the configuration database
taken before the first extraction cut-over. A 0.9.x agent (store schema 5)
refuses a schema 6 `plugins.db` with `UnsupportedSchema` before writing
anything, reports the plugin store unavailable and runs without plugins:
its built-in `git`, `docker`, `workspace`, `projects`, `github`, `gitlab`
and `jira` modules serve the stored legacy ids again, since the migration
never changes `deckpilot.db`. Going back with plugins means restoring the
`plugins-schema5-…` backup as `plugins.db`.

Legacy action ids of the removed built-ins (WP-C5, WP-C6,
[marketplace/module-migration.md](marketplace/module-migration.md) §11 D1,
D2): this build has no `github`, `gitlab`, `jira`, `git`, `docker`,
`workspace` or `projects` module; their bundled first-party plugins
(`deckpilot.<id>`) are the only implementation. Every legacy id
(`github.pull-requests`, `projects.cycle`) stays in `ACTION_ALIASES`
(`crates/deckpilot-core/src/alias.rs`) for good, and stored profiles,
layouts, workflows and exports are never rewritten. While the plugin does
not serve (not installed, disabled or uninstalled by the user, waiting for
consent, plugins off with `--disable-plugins`), a legacy id is unavailable
with the reason ("`<legacy>` now comes from <Plugin> (`<id>`): …"), never
an unknown type; there is no built-in fallback. Once the plugin serves, the
same keys and nodes run again unchanged. An upgrade from 0.9.x migrates
without the built-in crates: static descriptors
(`apps/agent/src/plugins/migration/descriptors.rs`, X13) read the stored
`modules` rows, and a removed module's saved settings go to
`ModuleRegistry::set_legacy_config`, so a per-action `credential` override
naming the module's own credential is still dropped. Settings, credentials,
projects and resource bindings are kept; without the Projects plugin
project switching is refused ("the Projects plugin is not active"), and
nothing is deleted. Tests: `apps/agent/tests/core_without_plugins.rs`
(WP-T1), the `plugins_cutover*.rs` upgrades, and
`crates/deckpilot-modules/tests/contracts.rs` against the frozen 0.9.0
contracts in `crates/deckpilot-modules/legacy/`.

Before it, protocol 13 and plugin API 1.6: localization
([i18n.md](i18n.md#plugin-localization),
[marketplace/sdk/localization.md](marketplace/sdk/localization.md)).
Protocol 13 adds the `locale` capability: the `setLocale` request, with
which the app tells the agent its effective language (a tag such as `pl`),
and the optional `locale` field of the status. The client never sends
`setLocale` to an agent below protocol 13 (`AgentClient::set_locale`
returns without sending, a raw request is refused locally with
`Unsupported`), and the agent refuses it from a connection of an older
protocol; such an agent, and every agent before an app said anything,
draws its texts in English and shows plugin texts in the plugin's
fallback chain from English. After a change the agent announces the
plugins whose manifests name translations with the existing `changed`
plugin events (protocol 10), which older apps already reload on. The
plugin runtime lists the feature `locale` in `getPluginRuntime`. Plugin API
1.6 adds the manifest's `locales`, `defaultLocale` and `t:` texts and the
capability operations `locale.get` and `locale.translate` (compatible
additions to ABI 1): a manifest with `locales` or `defaultLocale` needs
`^1.6` (the validator refuses it below), so an agent of plugin API 1.5
reports such a version `incompatible`; below 1.6 a `t:` text is plain text,
so older manifests are unchanged. An agent before 1.6 answers the new
operations `Unsupported`.

Before it, protocol 12 and plugin API 1.5: plugin
dialogs (`dialog.open`, the `dialogs` permission, [dialogs.md](dialogs.md)).
Protocol 12 adds the `pluginDialogs` capability: `dialogOpened` and
`dialogClosed` plugin events, sent only to a connection of protocol 12 that
announced the feature (`subscribePluginEvents { features: ["pluginDialogs"] }`),
and the `answerPluginDialog` request. A protocol 11 app never announces it,
so it receives none of them, and an agent of protocol 11 ignores the
announcement; nothing an 0.9.0 app or agent receives changes. A plugin that
asks for a dialog while no announcing app is connected gets `unavailable`;
a manifest with the `dialogs` permission needs `^1.5`, so a 0.9.0 agent
(1.4) reports it `incompatible`.

Besides these, 0.9.0 provides plugin API 1.4 (0.8.0 and 0.8.1 provide
1.3): a view's `context` and a manifest's `dependencies` and
`requiresDependencies` need it, and older agents refuse a manifest that
uses them; manifests without them install as before. The plugin store
(`plugins.db`, separate from the configuration database) goes from
schema 4 to 5, an additive table for dependencies, after an encrypted
backup in `plugins/.backups/`; a 0.8.1 agent refuses the upgraded file
without writing to it.

Schema 10 moves layouts, action instances and icons into shared tables
and rewrites the profile documents (document version 6); see
[Shared layouts](data-model.md#shared-layouts). Shared layouts need no
protocol of their own (protocol 11 is the live key states of the device
editor): the agent reports the layout each device shows in the existing
`DeviceInfo.layout` and the optional `DeviceInfo.previousLayout`
(older clients ignore it), and *Switch layout* and *Back to previous layout* are
action types of the `deck` module, which need no new request. An app or
agent of 0.6.0–0.8.1 refuses a schema 10 database before writing anything
(“schema version 10 is newer than supported version 9”), as earlier
releases refused newer schemas; going back means restoring the
`deckpilot-schema9-…` backup. A 0.8.1 agent that still had the database
open when a newer app upgraded it would read profile documents of version
6, which it refuses, instead of seeing profiles without layouts. Exports
without layouts of no profile stay payload version 2, which 0.6.0–0.8.1
import; an export of everything with such layouts is version 3, which
they refuse.

Schema 11 gives folder pages their protected Back key and Auto Exit
([The protected Back key](data-model.md#the-protected-back-key)): layout
documents gain the optional page fields `back` and `autoExit` (item
document version 1 is unchanged; the fields are additive) and migration 11
rewrites stored layouts after the usual encrypted backup
(`deckpilot-schema10-…`). A 0.9.0 app or agent refuses a schema 11 database
before writing anything (“schema version 11 is newer than supported
version 10”); going back means restoring that backup. No IPC change: the
reserved Back and Auto Exit are the agent's own, the move is reported in
the existing device status, and preview faces mark the key with an optional
`navigation.system` field, which older callers ignore. Exports carry the
fields; a 0.9.0 import ignores them (its folders get the automatic Back on
the first free key, as before), and importing an older export here applies
the migration rule. Plugin API stays 1.7.

Schema 12 makes folder keys core navigation controls
([Folder controls](data-model.md#folder-controls)): layout documents gain
the optional `recovered` list (item document version 1 is unchanged; the
field is additive) and migration 12 rewrites stored layouts after the usual
encrypted backup (`deckpilot-schema11-…`). An app or agent of schema 11
refuses a schema 12 database before writing anything (“schema version 12
is newer than supported version 11”); going back means restoring that
backup. No IPC change (protocol and plugin API stay as they are): folder
keys are decided from the bindings the agent already reads, and
`save_layout` refusals use new `invalid.folderControl.*` codes that older
apps show by their English message. Exports carry `recovered`; an older
import ignores it (the recovered bindings are lost there, the folder keys
work). Importing an older export here normalizes its folder keys with a
warning.

Schema 13 makes a folder's name the one title of its key
([key-text.md](key-text.md#folder-names)): migration 13 (after the usual
encrypted backup, `deckpilot-schema12-…`) drops a folder key's own title
equal to the folder's name and moves one that differs to the layout's
`recovered` list with the reason `folderLabel` and a migration note; shared
layouts are rewritten once, layouts without such titles stay byte for byte
the same. An app or agent of schema 12 refuses a schema 13 database before
writing anything; going back means restoring that backup. Imports and
saving apply the same rule (an import says so in a warning). No IPC change.
An older import of a new export reads `folderLabel` as an unknown reason
and refuses the layout, as with any newer value.

Text appearances of key titles (wrap, single line, auto fit, marquee;
[key-text.md](key-text.md)) are an optional `text` field of a binding's
appearance: no schema, document, payload or protocol change. A 0.9.0 agent
ignores the field and draws the title wrapped; a 0.9.0 app drops it when it
saves that layout. The app's layout preview reports how titles come out in
an optional `text` field of each control's face, which older callers
ignore.

DeckPilot 0.5.0 was never published. Its two draft prereleases (0.5.0-1
and 0.5.0-2) have since been deleted; only the tag `v0.5.0-2` remains. It
was the compatibility baseline that `tools/compat/matrix.sh` built until
0.15.0 was published and can still be built by hand (`tools/compat/matrix.sh v0.5.0-2`).
"0.5.0" in this page means that build.

The baseline is now the latest published release, named in
`tools/release-pipeline/compat-baseline` (its protocol and schema are in
the table above). The Compatibility workflow, the Release workflow and
`tools/release-readiness/check.sh --with-compat` all read that file, and
`matrix.sh` reads the old agent's protocol from the tag's
`PROTOCOL_VERSION` (override with `OLD_PROTOCOL`) and its schema from the
number of `MIGRATIONS` entries in the tag's
`crates/deckpilot-storage/src/sqlite.rs` (override with `OLD_SCHEMA`). It
checks the same count for this commit against what this commit's
`deckpilot-dev validation schema` reports. After a release is published,
move the file to its tag. The case "old agent given a database of this
commit" expects a refusal while main's schema is newer than the baseline's.
Right after a release that changed no schema, both support the same schema:
the case then expects the old agent to open the database like its own (there
is nothing to refuse) and switches back to the refusal by itself with
main's next schema change. A schema older than the baseline's fails.

## Protocol negotiation

- The app connects with the newest protocol it speaks. An agent before
  protocol 6 refuses a newer `hello` (`unsupportedProtocol`), so the client
  steps down one version at a time until one is accepted, down to protocol
  4 (`MIN_COMPATIBLE_AGENT_PROTOCOL`). The connection then uses the lower of
  the two protocols.
- What a connection can do is a list of **capabilities** derived from that
  protocol (`Capability::of_protocol`): `workflows` and `prepareForUpdate`
  (2), `moduleNamespaces` (3), `encryptedDatabase` (4),
  `backgroundExecutions` (5), `notifications` (6), `variables` (7),
  `workSession` (8), `variableRegistry` (9), `plugins` (10), `keyStates`
  (11), `pluginDialogs` (12), `locale` (13), `simulateInput` (14),
  `restoreBundled` (15), `livePreview` (16), `displayTemplates` and
  `keyLabels` (17), `structuredVariables` (18), `calls` (19),
  `pluginConnections` (20), `deviceStates` (21), `trayStatus` (22),
  `terminal` (23), `interactiveWorkflows` (24), `decisionWorkflows` (26),
  `workSessionConfirmation` (27), `triggerContext` and `keyEffects` (28).
  Agents
  from protocol 6
  also list them in `welcome`; the client never credits an agent with more
  than its protocol has.
- **No unsupported requests.** Every request has the protocol that
  introduced it (`Request::since_protocol`). The client refuses a newer
  request before sending it (`ClientError::Unsupported`, "the running agent
  (0.5.0-2) is too old for `listExecutions` … restart the agent"), and the
  agent refuses one sent anyway (`unsupported`). Events newer than a
  client's protocol are not sent to it.
- Agents before protocol 4 (DeckPilot 0.3 and earlier) cannot be used at
  all: the app reports **update required** and can only stop them (with
  protocol 1) and start its own agent.

## Compatibility states in the app

| State | When | What the app does |
| ----- | ---- | ----------------- |
| compatible | same version | everything available |
| agent outdated | agent older (e.g. after an update) | works with the negotiated protocol; names the features that are unavailable until the agent is restarted; offers the restart |
| agent newer | agent newer than the app | same, from the app's side; the app's own (older) agent must not be started against the newer database (it refuses it, see below) |
| update required | agent below protocol 4 | nothing configurable; offers to replace the agent |
| unknown | a version cannot be parsed | offers the restart |
| other distribution | the agent was delivered by another distribution channel than the app, for example an APT agent next to a GitHub app (rule R6 of [distribution/README.md](distribution/README.md#5-cross-channel-rejection-rules)) | says which installation each belongs to; offers the restart, which replaces it with the agent of the app's own bundle. Checked before the version |
| stopped | no agent | offers to start it; reconnects automatically when it runs again |

The channel comes from the agent's distribution record, an optional
`distribution` field in its status (`getStatus`, protocol 10 unchanged):
the channel, update provider, package format where the build knows it,
release channel, version, platform and architecture, all compiled into
the agent. Older apps ignore the field; agents of 0.6.0-alpha.3 and
earlier do not send it and were all GitHub builds, so the app treats them
as such and checks only their version, as before. A channel name the app
does not know counts as another channel.

The app keeps a subscription to the agent and reconnects every 2 s after
the agent stops or restarts; each reconnection negotiates again, so an
agent that was replaced by another version while the app stayed open is
recognised with its new version, protocol and capabilities.

## Matrix

"Real" means the actual binaries of both versions; "simulated" means a test
peer that behaves like the other version, using messages recorded from the
real binary (`crates/deckpilot-ipc/tests/fixtures/`). Results marked
*measured before 0.6.0-alpha.2* were recorded when main spoke protocol 6
with schema 7 and have not been recorded again for protocol 9 and schema 9.

| Case | How it is tested | Result |
| ---- | ---------------- | ------ |
| 0.5.0 app/client with 0.5.0 agent | real (`tools/compat/matrix.sh`) | works (protocol 4) |
| 0.6.0 client with 0.6.0 agent | real (matrix), agent and desktop tests | works (protocol 6; measured before 0.6.0-alpha.2) |
| 0.6.0 client with 0.5.0 agent | real (matrix: `real_agent` test against the running 0.5.0-2 agent); simulated (`peers` tests) | negotiates protocol 4 after refused `hello` 6 and 5; status read; `listExecutions` refused locally and never sent (measured before 0.6.0-alpha.2) |
| 0.5.0 client with 0.6.0 agent | real (matrix: the 0.5.0-2 CLI client); agent test with recorded protocol 4 messages | works with protocol 4; `welcome` lists protocol 4's capabilities; protocol 5 requests refused with `unsupported` |
| 0.8.1 agent given a schema 10 database | real (`tools/compat/matrix.sh v0.8.1`) | refused before anything is written; the database and key file stay byte-identical; this build still opens it |
| this build given a 0.8.1 database | real (matrix: database created by the 0.8.1 tools); storage tests on the `v0.8.1` fixture | upgraded to schema 10; profiles, layouts in order, bindings, active layouts, actions, icons, active profile and project kept |
| 0.5.0 agent given a 0.6.0 database | real (matrix) | refused ("schema version 7 is newer than supported version 5"); database and key file byte-identical afterwards; the 0.6.0 agent still opens it (measured before 0.6.0-alpha.2) |
| 0.6.0 agent given a 0.5.0 database | real (matrix: database created by the 0.5.0-2 tools) | upgraded to schema 7; profiles, active profile and project kept (measured before 0.6.0-alpha.2) |
| agent before protocol 4 | simulated (`peers`: a protocol 3 peer) | update required; stopping it with protocol 1 still works |
| protocol 5 agent | simulated (`peers`) | background executions without notifications |
| protocol 9 agent (before plugins) | simulated (`peers`) | every plugin request refused locally (`Unsupported`, needs protocol 10) and never sent |
| protocol 10 agent without plugins (any release build) | agent tests (`plugins_e2e`, `with_plugins_disabled_nothing_is_available`) | `getPluginRuntime` says why; every other plugin request fails with `unsupported` and reason `pluginsUnavailable`; plugin events are a separate message sent only after `subscribePluginEvents`, so older clients never see them |
| protocol 11 app or agent with a protocol 12 peer (plugin dialogs) | agent test `plugin_dialogs_reach_only_connections_that_announced_them`; IPC test `plugin_dialogs_are_protocol_12_and_announced` | the client leaves the announcement out below protocol 12 and the agent ignores it there; `answerPluginDialog` refused (`unsupported`) locally and by the agent; no dialog event reaches a protocol 11 connection or one that did not announce; with no announcing app a plugin's dialog is `unavailable` |
| protocol 12 app or agent with a protocol 13 peer (the app's language) | IPC test `a_protocol_12_agent_is_never_told_the_locale`; agent test `a_protocol_12_app_never_sets_the_language` (`tests/locale.rs`); IPC test `the_locale_is_protocol_13_and_only_a_tag` | the client does not send `setLocale` below protocol 13 and refuses it locally; the agent refuses it from an older connection; the status of an older agent has no `locale`; keys and plugin texts stay English; everything else works as before |
| protocol 13 app or agent with a protocol 14 peer (simulated presses) | IPC test `a_protocol_13_agent_is_never_asked_to_simulate_a_press`; agent test `a_protocol_13_app_cannot_simulate` (`tests/simulate_press.rs`); IPC test `simulated_presses_are_protocol_14`; desktop test `simulated_presses_answer_ran_confirmation_or_refused` | the client does not send `simulatePress` below protocol 14 and refuses it locally (the app answers `refused` with code `unsupported`); the agent refuses it from an older connection; nothing is pressed; everything else works as before |
| protocol 15 app or agent with a protocol 16 peer (live preview) | IPC test `a_protocol_15_agent_is_never_asked_for_a_live_preview`; agent test `a_protocol_15_connection_cannot_preview` (`tests/live_preview.rs`); IPC test `live_preview_is_protocol_16`; frontend `use-live-preview.test.tsx` | the client does not send the live preview requests below protocol 16 and refuses them locally; the agent refuses them from an older connection; the editor says changes reach the device when saved; everything else works as before |
| protocol 17 app or agent with a protocol 18 peer (structured variables) | IPC tests `structured_variables_need_protocol_18` (`protocol.rs`) and `a_protocol_17_agent_has_no_structured_variables` (`tests/peers.rs`) | an older app receives structured types as `json` without members or keys, no members-only entries, structured previews as `redacted` and the nearest older missing reasons; nothing it sends changes; a newer app with an older agent sees no repository variables |
| protocol 18 app or agent with a protocol 19 peer (Calls) | IPC test `a_protocol_18_agent_is_never_asked_about_calls` (`tests/peers.rs`); agent test `a_protocol_18_connection_cannot_ask_about_calls` (`tests/calls.rs`); IPC tests `calls_need_protocol_19`, `calls_requests_refuse_bad_names_and_serials`, `calls_status_and_device_entries_carry_no_private_text`, `back_to_work_is_set_in_range_only` and `a_calls_layout_without_pages_or_back_reads_as_none` | the client does not send `getCallsStatus`, `setCallsOverlay`, `restoreCallsLayout` or `setCallsBackToWork` below protocol 19 and refuses them locally; the agent refuses them from an older connection and sends it no `callsChanged`; the app's Calls settings stay hidden; everything else works as before |
| protocol 18 app or agent with a protocol 20 peer (plugin connections) | IPC tests `a_protocol_18_agent_is_never_sent_a_connection_or_its_token` (`tests/peers.rs`) and `requests_are_checked_and_never_show_the_token` (`connections.rs`) | the client does not send the connection requests below protocol 20 and refuses them locally, so no token leaves the app; the agent refuses them from an older connection; an older app shows no Connections settings; everything else works as before |
| protocol 16 app or agent with a protocol 17 peer (variables in key titles, key labels) | IPC test `a_protocol_16_agent_is_never_asked_to_resolve_display_templates` (`tests/peers.rs`) | the client does not send `listDisplayVariables` or `resolveDisplayTemplates` below protocol 17 and refuses them locally; the app shows titles resolved by the core alone; labels travel only as optional fields that an older peer ignores; everything else works as before |
| protocol 22 app or agent with a protocol 23 peer (terminal sessions) | agent test `only_the_configuration_app_of_protocol_23_uses_terminals` (`tests/terminal.rs`); IPC test `terminal_sessions_need_protocol_23` (`protocol.rs`) | the client does not send the terminal requests below protocol 23 and refuses them locally; the agent refuses them from an older connection and from clients that are not the configuration app; no `terminal` message or `terminalsChanged` reaches an older connection; everything else works as before |
| protocol 23 app or agent with a protocol 24 peer (interactive workflows) | IPC test `interactive_workflows_need_protocol_24` (`protocol.rs`); agent test `answers_are_checked_runs_can_be_cancelled_and_only_the_app_may_answer` (`tests/interactive_workflows.rs`) | the client does not send the interaction requests below protocol 24; the agent refuses them from an older connection and from clients that are not the configuration app; no `pendingInteractionsChanged` reaches an older connection; a paused run reads as `running` |
| protocol 26 app or agent with a protocol 27 peer (the Workday confirmation window) | IPC test `a_protocol_26_agent_is_never_sent_a_confirmation_window_setting` (`tests/peers.rs`); IPC unit test `work_session_confirmation_is_protocol_27` (`protocol.rs`); agent test `settings_are_checked_saved_and_read_back` (`tests/work_session_ipc.rs`: a save without the new fields keeps them); Tauri test `a_window_setting_an_older_agent_cannot_store_is_explained`; frontend `keeps the approval lifetime with an agent that has no confirmation window` | the client never sends a confirmation window setting to a protocol 26 agent (refused locally, nothing sent) and the agent refuses one from such a connection; an older client receives settings and the snapshot without the new fields, and its saves keep them; the app shows the approval lifetime with an older agent; everything else works as before |
| protocol 27 app or agent with a protocol 28 peer (trigger context, key effects) | IPC tests `the_trigger_context_needs_protocol_28` (`protocol.rs`) and `key_effects_need_protocol_28` (`key_effects.rs`); agent test `profiles_are_managed_through_the_agent` (`tests/key_effect_profiles.rs`); Tauri test `refusals_keep_their_reason` | an older client's catalogs leave the trigger variables out; the client never sends the key effects requests below protocol 28 and the agent refuses them from an older connection; no `keyEffects` message reaches a connection that did not watch; the app says the agent must be restarted (`effectsAgentTooOld`); everything else works as before |
| agent temporarily unavailable | desktop tests (`stopped` state), connect timeouts (`deckpilot-ipc`) | stopped state; no request hangs |
| agent restarted during a running workflow | agent test `runs_of_a_stopped_agent_are_recorded_as_interrupted` | run recorded as interrupted; history kept |
| agent version changed while the app stays open | bridge reconnect (negotiates again); simulated peers per version | covered by the same negotiation; not tested end to end with a running app window |

Run the real matrix locally with `tools/compat/matrix.sh [<old tag>] [<work dir>]`
(default: the baseline above); CI runs it against the baseline on Linux for
changes to the IPC, storage or agent code
(`.github/workflows/compatibility.yml`). It uses throwaway data protected by
the development password, never a credential store.

## Lifecycle

| Situation | Behaviour | Evidence |
| --------- | --------- | -------- |
| Fresh installation | database created by the agent with a system key; empty Action Library | agent/desktop tests (`a_fresh_install_…`, `fresh_installation_has_an_empty_action_library`) |
| Agent already running | a second agent exits (instance lock) | `single_instance_shutdown_and_client_reconnect` |
| App closed while the agent runs | the agent and its runs continue | agent runs are independent of clients (`device_bound_workflows_run_in_the_background`) |
| App reopened | reuses the unlocked agent | `a_restarted_app_reuses_the_unlocked_agent_without_asking` |
| Agent crash or stop during a run | runs marked interrupted on stop and on the next start | `runs_of_a_stopped_agent_are_recorded_as_interrupted` |
| Agent restart from the app | refused while workflows run; with confirmation the runs are interrupted and recorded | `restarting_the_agent_never_ends_running_workflows_silently` |
| App/agent update | installation waits while workflows run (automatic installation retries later; manual installation says why); the intent is recorded, the old agent's endpoint and instance lock are both gone before anything is installed, and the next start completes or reports the update ([updates.md](updates.md#recovery-after-an-interrupted-update)) | `InstallContext::agent_busy` from `runningExecutions`; policy tests; `updates_tests.rs` (`install`, `recovery`) |
| Agent of another installation | refused (other distribution); the restart starts this app's agent only once the other one released the instance lock | `deckpilot-update` compatibility tests; `agent.rs` tests |
| IPC endpoint conflicts | endpoint per data directory; bounded connect | `deckpilot-ipc` endpoint tests |
| Incompatible pair | old agent refuses the newer database without changing it | matrix |
| System restart, logout/login | agent started by autostart; database opens with the system key | manual (release validation); not automated |
| Multiple app windows | one app process; module windows by identifier | `native_windows_are_opened_by_identifier_and_reused` |

An update never ends a running workflow silently: it waits, or the user
cancels the runs, which the history records as cancelled or interrupted.
