# Switching the old GitHub and GitLab plugins' keys to Git Providers

> **Status: proposal, not implemented.** Nothing in this document exists
> in the code yet. It describes phase 2 of the Git Providers migration,
> the step after the import of an old plugin's server (phase 1): moving
> the old plugins' keys and workflows to Git Providers' legacy actions,
> through a succession table (`PLUGIN_SUCCESSION`) and a parameter rule
> that injects the connection (`ParamRule::InjectConnection`). Both names
> are proposed here; neither exists yet. It follows the pattern of the
> module migration engine ([module-migration.md §5.6](module-migration.md#56-the-migration)
> and [§5.9](module-migration.md#59-rollback-and-downgrade)). Binding owner
> decisions: A9 (the time limit is kept), F2 (legacy credentials stay
> until the new connection is verified), F3 (private networks and
> self-hosted servers need explicit permission).

## 1. Where things stand

- **Phase 1, on main (behind plugin API 1.14).** `importPluginConnection`
  (#494) makes the old `deckpilot.github` or `deckpilot.gitlab` plugin's
  server a read-only Git Providers connection with `legacy_source` set. It
  copies the token only when the user asks for it. The old plugin's
  settings, credential row and consents are never changed
  (`apps/agent/src/plugins/legacy_import.rs`).
- **Phase 1, in review.**
  - Keeping the old `timeoutSeconds` in `legacyGithubTimeoutSeconds` or
    `legacyGitlabTimeoutSeconds` (A9): host #542; the plugin's side,
    deckpilot-plugins #108, is merged.
  - The app's import screen in Settings › Connections: #558.
- **The successor's targets (merged in deckpilot-plugins, unreleased).**
  Git Providers declares one hidden
  `legacy-<plugin>-<action>` action per old action, with exactly the old
  contract plus a `connection` parameter (deckpilot-plugins
  `official/git-providers/src/legacy`).
- **Missing: phase 2.** Keys and workflows still name
  `deckpilot.github.*` and `deckpilot.gitlab.*` and run on the old plugins.
  This document proposes how the user moves them, and how they move back.

## 2. Principles

1. **Nothing moves without the user.** The old plugin serves its action
   ids until the user consents to the switch-over for that old plugin,
   in one decision per old plugin. The switch is never automatic, not
   even after a successful import.
2. **Verified before trusted (F2).** The switch-over is offered only for
   the connection the old plugin was imported into (`legacy_source`), and
   only once that connection's last test or request succeeded (`ok`)
   with a token. The old plugin's credential is never deleted, rewritten
   or moved by phase 2. It goes only when the user uninstalls the old
   plugin without keeping its credentials, as for any plugin.
3. **Stored documents never change.** As with module aliases
   ([module-migration.md §5.2](module-migration.md#52-action-type-aliases)),
   keys keep `deckpilot.github.pull-requests`. Only the routing changes,
   so an older app or agent on the same data keeps working.
4. **Reversible at any time.** "Switch back" routes the ids to the old
   plugin again, and nothing is lost. A switched plugin whose successor or
   connection can no longer serve falls back to the old plugin when it is
   still installed and enabled.
5. **Nothing widens (F3).** The connection carries the server, its
   methods (`GET` only for an import) and its private-network consent.
   The switch-over neither adds nor derives any of them.

## 3. The succession table (core)

A static table next to `ACTION_ALIASES`
(`crates/deckpilot-core/src/alias.rs`), one block per old plugin:

```rust
pub struct PluginSuccession {
    pub legacy: &'static str,   // "deckpilot.github.pull-requests"
    pub target: &'static str,   // "deckpilot.git-providers.legacy-github-pull-requests"
    pub from: &'static str,     // "deckpilot.github"
    pub to: &'static str,       // "deckpilot.git-providers"
    pub params: &'static [ParamRule], // [InjectConnection("connection")]
}
// One entry per legacy action of Git Providers: 6 for deckpilot.github
// and 6 for deckpilot.gitlab (deckpilot-plugins
// official/git-providers/src/legacy/mod.rs, `ACTIONS`).
pub const PLUGIN_SUCCESSION: &[PluginSuccession] = &[ /* 12 entries */ ];
```

**`ParamRule::InjectConnection(key)`.** The host sets the target's `key`
to the id of the connection whose `legacy_source` is `from`. The value
is never stored in a document, never taken from a mapping, reference or
workflow input, and never chosen by the plugin. That matches the agent's
rule for `connection` parameters in `apps/agent/src/plugins/engine.rs`:
`connection_spec` gives the core a plain text parameter that holds the
connection's id, and the plugin action's handler keeps the keys of its
`connection` parameters so that only the user's own choice reaches the
plugin. When there is no such connection, or
it is turned off, removed or not `ok`, the run does not reach the
successor (see §5). The legacy actions use `GET` only, whatever the
connection allows.

A contract check like `alias::incompatibilities` compares each `legacy`
action of the old plugin's pinned contract with its `target`. Their
parameters (besides the injected one), outputs, error codes and node
specs must match, which deckpilot-plugins `src/legacy/tests.rs` already
asserts on the plugin side. A mismatch makes the old plugin
`not_eligible`.

## 4. The journal (plugin store)

A table in `plugins.db` (the next schema, additive), one row per old
plugin, with the same discipline as `module_migrations`: no values, no
secrets, and each step checks its target first, so a rerun is harmless.

```sql
CREATE TABLE plugin_successions (
    from_plugin  TEXT PRIMARY KEY,   -- 'deckpilot.github'
    to_plugin    TEXT NOT NULL,      -- 'deckpilot.git-providers'
    connection   TEXT,               -- the imported connection's id
    phase        TEXT NOT NULL CHECK (phase IN ('not_eligible', 'ready',
                     'cut_over', 'switched_back', 'failed')),
    reason       TEXT,               -- a reason code, never a value
    decided_by   TEXT,               -- 'user:succession:deckpilot.github'
    updated_at   INTEGER NOT NULL
) STRICT;
```

**Phases.**

| Phase | When | Old ids are served by |
| --- | --- | --- |
| `not_eligible` | no imported connection, contract mismatch, successor not enabled, or the connection not yet `ok` (reason says which) | the old plugin |
| `ready` | all checks pass; the app offers "Switch keys to Git Providers" | the old plugin |
| `cut_over` | the user consented | the successor, with the connection injected |
| `switched_back` | the user pressed Switch back | the old plugin; offered again only on the user's request |
| `failed` | a step failed (reason, attempts as in module migrations) | the old plugin |

The worker recomputes `ready` and `not_eligible` at every start and after
every change to either plugin or the connection. It never moves a row to
`cut_over` by itself.

## 5. Routing

`LegacyRouting` gains a per-plugin route, computed from the journal as
the module routes are:

| Phase | Successor and connection | Old plugin | Result for `deckpilot.github.*` |
| --- | --- | --- | --- |
| not `cut_over` | any | enabled | the old plugin (today) |
| `cut_over` | successor enabled, connection on and `ok` or `untested` since its last token | any | the successor's `legacy-*` action, connection injected |
| `cut_over` | successor disabled, broken or missing, or the connection off, removed or `unauthorized` | enabled | the old plugin, with a warning in the Activity view (fallback; the old token is still there by principle 2) |
| `cut_over` | as above | uninstalled or disabled by the user | unavailable, naming the reason ("the Git Providers connection was removed") |

A fallback never changes the phase. The user sees it and can Switch back
or fix the connection.

## 6. The user's flow (app)

Everything is behind `connectionsAvailable()` until plugin API 1.14 ships.

1. Settings › Connections, under the imported connection: "Used by N keys
   and M workflows of the GitHub plugin." Once the connection is `ok`, a
   **Switch keys to Git Providers…** button appears.
2. The dialog names the old plugin and the connection (server, read-only,
   private network if any), the time limit kept (A9), and the keys and
   workflows that move, by name. It says that the old plugin and its token
   stay, and that Switch back restores everything. The user confirms. That
   is `decidePluginSuccession { from, approve: true }`, recorded as
   `user:succession:<from>`.
3. Afterwards the old plugin's row in the Marketplace says "Its keys run
   on Git Providers," with **Switch back**
   (`revertPluginSuccession { from }`). Removing the old plugin stays a
   separate, ordinary uninstall, which offers to keep its credentials.

IPC: `listPluginSuccessions`, `decidePluginSuccession` and
`revertPluginSuccession` (a new protocol and a `pluginSuccession` runtime
feature), plus a `successionChanged` plugin event for subscribers. An
older app never sends them; an older agent refuses them.

## 7. Rollback and downgrade

- **Switch back** is one transaction: phase `switched_back` and routing
  to the old plugin. The connection, its token and the successor's
  settings stay, so switching again needs no new import.
- **An older agent** (no succession) never reads `plugin_successions`. It
  refuses the newer `plugins.db` schema as usual and runs without
  plugins. One that knows the schema but not the succession routes the
  old ids to the old plugin, which is still installed with its token.
  Downgrading loses nothing but the switch.
- **Turning plugins off** behaves as today.

## 8. Tests the implementation needs

- Core: the table's every entry has an injected `connection`, and no
  stored value or mapping can set it. The routing table above, row by row.
- Store: the journal's phases. `cut_over` only through the user's
  decision. Switch back is all or nothing. The old plugin's credential,
  settings and consents are unchanged through every phase. The store
  tests that #542 adds for phase 1 (in review) do the same for the
  import.
- Agent, against local mocks only (`apps/agent/tests/support/https.rs`):
  - a key of `deckpilot.github.pull-requests` runs on the successor with
    the connection after the switch, and on the old plugin before it and
    after Switch back;
  - it falls back when the connection is turned off;
  - a private-network connection is used only with its consent;
  - the time limit is the carried one.
- App: the dialog lists the keys and the kept time limit, the button
  appears only for an `ok` connection, and Switch back works. Nothing is
  shown without `VITE_DECKPILOT_CONNECTIONS=1`.

## 9. Open questions for the owner

1. Should "untested since its last token" count as usable after the
   cut-over (§5), or only `ok`? Proposed: the switch-over itself needs
   `ok`; afterwards `untested` (a replaced token) keeps routing, and the
   first failure falls back.
2. Should Switch back be offered for a limited time only? Proposed: no
   limit, for as long as the old plugin is installed.
3. Should the app suggest uninstalling the old plugin after a period
   without fallbacks? Proposed: no. Removal stays the user's own act.
