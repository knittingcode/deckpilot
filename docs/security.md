# Security

DeckPilot keeps all configuration on the local computer. Since version 0.4
the configuration database is always encrypted. This document describes
what is protected, how the key is protected, what each mode guarantees, and
where the limits are.

## What is protected

The configuration database (`deckpilot.db` in the data directory) holds
profiles, projects, actions, workflows, layouts, module settings, this
computer's resource bindings (paths, URLs), runtime state and the security
settings. It is encrypted with **SQLCipher** (AES-256 in CBC mode with
per-page HMAC-SHA512, provided by a statically linked OpenSSL) using a
random or derived 256-bit key. Without the key, the file reveals nothing
but its size. Encryption is on in both protection modes; there is no
unencrypted mode.

Not encrypted: `deckpilot.vault.json` (which protection is used, with its
non-secret parameters), logs (which never contain configuration values,
keys or passwords; `logs/output.log` also holds what the Rust runtime and
system libraries print, unfiltered, see `background-agent.md`), the IPC
token file (protected by file permissions),
and `deckpilot.unencrypted-backup*.db`: the original of a database from an
earlier, unencrypted version, kept after its migration until the user
deletes it (see
[Encrypting a configuration from an earlier version](#encrypting-a-configuration-from-an-earlier-version)).
That copy holds everything the old database held, in plaintext. It is
protected only by the data directory's permissions (`0700` when DeckPilot
creates the directory) and is not removed automatically.

## Protection modes

| | System key (default) | Password |
| --- | --- | --- |
| Key | 256 random bits from the OS random generator | Argon2id(password, random salt) |
| Where the key lives at rest | the operating system's credential store | nowhere; derived from the password when needed |
| Opening after a restart | automatic, when the user logs in | the password must be entered |
| After an update | no prompt (unless the policy asks) | the password is needed after the restart anyway |
| Protects against | a stolen or copied disk or backup *without* the user's login; other user accounts | the same, and anyone who can use the logged-in session but does not know the password |
| Does not protect against | someone or something using the logged-in session | malware in the session while unlocked |

Switch in **Settings → Security → Unlock method**. Switching is a sensitive
operation (see below) and re-encrypts the database with a new key; if any
step fails, the database and its previous protection stay as they were.

### System key

On first start the background agent creates a random 256-bit key, stores
it in the credential store, reads it back to verify it, writes the vault
file and creates the encrypted database. No password is involved.

| Platform | Credential store | Protection |
| -------- | ---------------- | ---------- |
| macOS | login Keychain, generic password item | encrypted with the login keychain; the item's access list contains the agent executable |
| Windows | Credential Manager (generic credential, *local machine* persistence, not roaming) | encrypted per user with DPAPI |
| Linux | Secret Service over D-Bus (GNOME Keyring, KDE Wallet) | encrypted in the user's login collection |

- **No fallback.** If the credential store is not available (no Secret
  Service on a headless Linux, a locked or reset keychain, access denied),
  DeckPilot does not store the key anywhere else. On first start the app
  explains the problem and offers to retry or to use a password instead —
  the user's explicit choice. An existing configuration stays locked with a
  clear message ("the key could not be read from the credential store"); it
  is not retried in a loop and nothing is re-created.
- **Never replaced.** A missing database is never re-created behind the
  user's back: when the key file shows that a configuration existed but
  `deckpilot.db` is gone (moved, deleted, a drive not connected), nothing is
  created and the app explains the situation; only an explicit "Start a new
  configuration" moves the old key file aside (it is kept, as is its key)
  and creates an empty configuration. A first setup is staged so that an
  interruption never leaves a key file without its database. Changes to the
  files are serialized between the agent and the app with a lock file
  (`deckpilot.vault.lock`).
- **Never overwritten.** Every key has its own random identifier (recorded in
  the vault file; entries are named `database-key-<id>` under the service
  `DeckPilot`). Storing never overwrites an existing entry, and DeckPilot
  never deletes a key that a database or a backup may still need: after
  switching to a password, the previous key stays in the store (encrypted
  backups made before the switch need it). You can remove such entries
  yourself once those backups are no longer needed.
- **One reader.** Only the background agent reads the credential store. The
  configuration app receives the key from the agent over the authenticated
  local socket. This keeps a single executable in the keychain item's access
  list, so restarting the agent or the app never prompts (verified on macOS).
- **macOS and code signatures.** The Keychain grants access to the item to
  the agent's *code identity*. When that identity changes — every update of
  a build that is not signed with a Developer ID, and every rebuild of the
  agent during development — macOS asks for the login keychain password
  before the agent may read the key ("Always Allow" covers that build
  only). DeckPilot does not hang meanwhile: the agent keeps running, the app
  shows "Waiting for the macOS Keychain", and if access is denied the
  configuration stays locked with a "Try again" button. Releases signed with
  a Developer ID keep a stable identity across updates (the agent also has a
  fixed signing identifier from an embedded `Info.plist`) and are not asked;
  until signing is configured (see [releasing.md](releasing.md)), the
  "no prompt after an update" promise of the system key does **not** hold on
  macOS. Windows Credential Manager and the Secret Service have no
  per-application access list, so updates do not prompt there.
- **Startup.** The key is read on a background thread, so a credential store
  prompt never blocks the agent. If the store cannot be *reached* (no D-Bus
  session yet, the keyring daemon starting after the agent at login), the
  agent tries again after 2, 4, 8, 16, 32 and 64 seconds. A *refusal* (a
  locked or reset keychain, a cancelled or denied prompt) is never retried
  by itself, so the user is not asked again and again; "Try again" in the
  app asks once more.
- **Linux.** Items are created in the default (login) collection, labelled
  "DeckPilot database key". If that collection is locked, the keyring shows
  its own unlock prompt. Windows stores the credential with *local machine*
  persistence; DPAPI ties it to the user's Windows password.
- **Not a backup.** The key in the credential store protects the copy on
  this computer only. It does not move to another computer, and if the user
  account, the keychain or the computer is reset or lost, the configuration
  cannot be opened. **Keep an encrypted export** as the backup (see below).
- **Tested against the real stores.** `crates/deckpilot-keystore/tests/
  system_store.rs` stores a key in the platform store and reads it back from
  a new connection and from a new process, as after a restart or an update.
  It also checks that the entry is never overwritten, is invisible under
  another service name and is gone after deletion. It runs only with
  `DECKPILOT_TEST_SYSTEM_KEYSTORE=1` and uses throwaway service names
  (`DeckPilot Test <random>`, enforced) that it deletes again. CI runs it
  on macOS, Windows and Linux (GNOME Keyring in a D-Bus session). A unit
  test fixes the service and account names, which an update must never
  change. Continuity across an update of a Developer ID-signed agent on
  macOS (same code identity, no prompt) cannot be tested this way and needs
  the signed release builds.

### Password

```
password ──Argon2id──▶ 256-bit database key ──raw key──▶ SQLCipher
                ▲
   deckpilot.vault.json: algorithm, version, memory, iterations,
   parallelism, random 16-byte salt
```

- **Key derivation:** Argon2id (`RustCrypto` `argon2`), 64 MiB memory,
  3 iterations, 1 lane, a random 16-byte salt per database. These defaults
  are above the OWASP minimum (19 MiB, 2 iterations) and take well under a
  second on current hardware.
- **One derivation layer:** the key is passed to SQLCipher as a *raw key*
  (`PRAGMA key = "x'…'"`), which skips SQLCipher's own PBKDF2 passphrase
  derivation. The same applies to system keys.
- **Verification:** a wrong password yields a key whose HMAC check fails on
  the first page; SQLCipher refuses to read and nothing is written. There is
  no separate password hash that could be attacked offline more cheaply than
  the database itself.
- **Storage:** the password is never stored. There is no password recovery.

### Common to both modes

- Keys exist in memory of the configuration app and the agent while
  unlocked, in buffers that are zeroized when dropped (`zeroize`). Secret
  types are redacted from `Debug` output, so they cannot end up in logs by
  accident. Where third-party code (JSON serialization, IPC framing,
  SQLCipher internals, the credential store libraries) briefly copies a key,
  those copies are not under DeckPilot's control.
- Keys and passwords never appear in command-line arguments, environment
  variables, log files, the vault file or persistent IPC tokens.
- **No custom cryptography:** DeckPilot only composes maintained libraries
  (SQLCipher/OpenSSL, `argon2`, `chacha20poly1305`, `keyring-core` with the
  platform stores, the OS random generator, the OS authentication dialogs).

## Lifecycle

| Situation | System key (default) | Password |
| --------- | -------------------- | -------- |
| First start | The agent creates the key and the encrypted database; the app opens without a prompt. | Only when chosen (e.g. no credential store): the password is entered twice. |
| Login / computer restart | The agent starts with the login, reads the key and restores the active profile, project and layouts. | The agent starts locked; devices show "Locked"; the app asks for the password. |
| App restart while the agent runs | The app gets the key from the agent. | The same. |
| Agent restart | Unlocks itself again. | The app (if open) hands it the key. |
| Update | No prompt; the database is not re-encrypted. | The password is needed after the restart. |
| Credential store unavailable | Locked, with the reason; "Try again" once it is available. | Not affected. |
| Lock now / auto-lock | Unlock with Touch ID or the login password (macOS). | Unlock with the password. |

## Locking and authentication

**Settings → Security** has two policies, stored in the encrypted database:

- **Lock automatically:** *Never* (default), *when the computer sleeps*,
  *when the screen locks or the computer sleeps*, *after 15 minutes* or
  *after 1 hour of inactivity*. Inactivity means no device input and no
  configuration change. Sleep is detected by the agent on every platform (a
  wall-clock jump between its checks every 5 seconds). The screen lock is
  detected where it can be read reliably, and the option is disabled with
  an explanation elsewhere:

  | Platform | Screen lock source |
  | -------- | ------------------ |
  | macOS | the window server session (`CGSSessionScreenIsLocked`) |
  | Linux | systemd-logind's `LockedHint` of the session (set by GNOME, KDE Plasma and other lockers; desktops that do not set it are not detected) |
  | Windows | not implemented; the option is not available |

  DeckPilot locks when the screen *becomes* locked, so unlocking DeckPilot
  while the screen is still locked does not lock it again at once. While
  locked the devices show "Locked" and run no actions. A lock is never
  undone by a read of the system key that was asked for before it (a slow
  credential store, or an automatic retry after the store was
  unreachable): unlocking again takes a new request from the app, with
  the authentication the app asks for.
- **Ask for authentication:** *only for sensitive operations* (default),
  *also after updates*, or *also every time DeckPilot starts*.

**Sensitive operations always require a fresh authentication**, valid for
two minutes and used up by one operation: exporting the configuration,
switching the unlock method, changing these settings, and deleting the
unencrypted copy of a legacy database. Changing the password requires the
current password. Switching profiles or projects, device operations and
running workflows never ask. Module credentials (schema 7, for example the
*Credentials* section of the HTTP module's settings) are not a sensitive
operation: the app never reads a secret
back, but adding, replacing or removing a credential does not ask for
authentication.

How the user is verified:

| | macOS | Windows, Linux |
| --- | --- | --- |
| Password mode | the DeckPilot password | the DeckPilot password |
| System key | Touch ID or the login password, through `LocalAuthentication` | an explicit confirmation only |

Touch ID is used only through the operating system's dialog; DeckPilot never
sees fingerprints or the login password. Without a system authentication
(Windows Hello and polkit are not integrated yet), a system-key setup offers
neither automatic locking nor the stricter authentication policies: they
would not be backed by anything. Sensitive operations then ask for an
explicit confirmation, which prevents accidents but not access by someone at
the unlocked computer — choose a password if that matters.

The lock and these checks are enforced by the configuration app and the
agent. In system-key mode they are a barrier in the user interface, not a
cryptographic one: a process running as the same user can read the key from
the credential store or ask the agent (next section).

### Plugin connections

Tokens of plugin connections (plugin API 1.14: a GitHub, a GitHub
Enterprise Server, a GitLab the user connects a plugin to) are stored only
in the plugin database (`plugins.db`), which is encrypted (SQLCipher) with
a key derived from the configuration database's key, so it is protected
exactly like the configuration (the operating system's credential store,
or the password); never in a setting, a profile, a
workflow, a script, a log, an export, a key title or a device image. The
app sends a token once, over the authenticated local IPC, and no answer
carries it back (only whether one is stored, and since when). The agent
injects it only into requests to that connection's own server and path,
redacts it from everything the plugin receives, refuses a redirect off the
server, verifies certificates against the operating system's trust store
(there is no option to skip verification or to trust a certificate
automatically), and reaches a private network only with the connection's
own consent; this computer, link-local and metadata addresses are never
reachable. A plugin can use only the connections an action's parameters
name. Removing a connection deletes its token at once.

## Trust boundary between the app and the agent

The agent reads the system key, or receives the key that the configuration
app derived from the password (the key, **not the password**), over the
local IPC socket. The app gets the key back from the agent
(`getDatabaseKey`) so that reopening the window does not ask again.

The IPC socket is authenticated with a random token stored in a file only
the user can read (and the socket itself is only accessible to the user).
Consequently, **any process running as the same user while DeckPilot is
unlocked can obtain the key** — the same as with other unlocked password
managers and keychains. Encryption protects the configuration at rest: on a
stolen disk, in backups, or from other user accounts. It does not protect
against malware running in your session.

## Development builds

Development and test builds never touch an installed DeckPilot's keys:
debug builds and isolated data directories (`DECKPILOT_DATA_DIR`) use the
credential store service `DeckPilot Development`, and automated tests use an
in-memory store and a scripted authentication — no real credentials are
read, written or deleted by tests. To remove development keys on macOS:
`security delete-generic-password -s "DeckPilot Development"` (repeat until
none is left).

## Encrypting a configuration from an earlier version

DeckPilot 0.3 stored the database unencrypted. On the first start of 0.4 the
agent detects it (by its header) and encrypts it with a new system key. If
the credential store is not available, nothing is changed and the app
explains the migration and offers a password instead.

1. The integrity of the old database is checked and its write-ahead log is
   folded into the main file.
2. An encrypted copy is written directly with `sqlcipher_export` (no
   intermediate unencrypted file) and verified: integrity, schema version and
   the row count of every table.
3. The files are swapped with renames. The original is kept as
   `deckpilot.unencrypted-backup.db` until the user deletes it in Settings.
   Interrupted migrations are repeated or completed on the next start.
   On Unix the copy (and an older copy moved aside as
   `deckpilot.unencrypted-backup-<time>.db`) gets mode `0600`; on Windows
   it keeps the permissions of the data directory.

An unencrypted database that holds stored credentials (schema 7, which no
unencrypted release wrote) is refused and left unchanged, because its
original would keep the secrets in plaintext.

### Removing the unencrypted copy

Settings offers to delete it (a sensitive operation). **Deleting a file does not guarantee that its
contents are unrecoverable**, especially on SSDs (wear levelling), on
copy-on-write file systems (APFS, Btrfs) and in backups or snapshots
(Time Machine, Windows File History, cloud sync). For a thorough cleanup:

- Use full-disk encryption (FileVault, BitLocker, LUKS); then the deleted
  blocks were encrypted all along.
- Delete the copy, then remove it from backups and snapshots that contain it,
  or let them expire.
- On SSDs, rely on full-disk encryption (or the drive's secure-erase
  function when retiring the drive) rather than overwriting tools.

## Shared variables

Shared variables (schema 8) are stored in the encrypted database like the
rest of the configuration. They never hold secrets: a `secretRef` variable
stores the *name* of a credential, and the secret stays in `credentials`,
readable only by an action with the credentials capability through its
execution. A variable marked `sensitive` is stored like any other value in
the encrypted database, but is only ever shown redacted (previews, errors,
events, history, exports). Values of one profile are never visible to
another profile: the snapshot the agent resolves from contains only the
global values and those of the profile and its projects. Values are never
expanded again, so a stored value cannot pull in another variable.

## Backups and schema upgrades

Before a schema upgrade, DeckPilot checks the database's integrity, writes an
**encrypted** copy with the same key to `backups/` next to the database,
verifies it, and only then upgrades in a single transaction. The result is
recorded in `migration_history`. The newest five backups are kept. A copy
is written under a temporary name (`….db.partial`) and gets its backup name
only once verified, so an interrupted backup never replaces a good one; an
interrupted upgrade leaves the database as it was. An upgraded database that
fails the integrity check after the commit is refused, naming the backup, at
every start until a check passes. See
[data-model.md](data-model.md#compatibility-between-versions) for the
version policy.

Every connection is opened through one place that first initializes
SQLite once per process and then checks the connection itself: `PRAGMA
cipher_version` must answer (plain SQLite linked by mistake is refused
before anything is read, encrypted, backed up or migrated) and SQLCipher's
`sqlcipher_export()` must be present. SQLCipher registers that function at
the end of SQLite's first initialization, after SQLite already counts as
initialized; a connection opened by another thread in that moment would
lack it for good, and the backup before an upgrade would fail. Such a
connection is replaced by a new one, and the open is refused
(`SqlCipherIncomplete`) if that does not help. The export used for
backups, re-encryption and the migration of an unencrypted database checks
the same before it touches the target.

## Encrypted exports

Exports are the backup and the way to move a configuration to another
computer, in both protection modes. They are separate files protected by an
**export password** chosen per export, independent of the database key and
of the credential store. Format (`.deckpilot`, JSON):

```json
{ "header": "{…}", "ciphertext": "<base64>" }
```

The header contains `format: "deckpilot-configuration"`, `version: 1`,
`cipher: "xchacha20poly1305"`, a random 24-byte nonce, the Argon2id
parameters with their own random salt, the creation time and the app
version. The exact header text is authenticated as associated data of
XChaCha20-Poly1305 (`RustCrypto` `chacha20poly1305`), so any change to it
or to the ciphertext is detected. A wrong password and a modified file are
reported the same way.

The payload (version 2; version 1 exports still import) contains profiles
(with projects, actions, workflows, layouts and their bindings), the
portable settings of feature modules, portable application settings (how
updates are checked and applied), the logical resource keys the profiles use
with their kinds, and shared variables: the user's definitions and the
values of the exported profiles and their projects; global values only when
the application settings are exported. Values of sensitive variables, and
their defaults, are never exported; a `secretRef` value is only a
credential's name. A DeckPilot that reads only payload version 1 refuses a
version 2 export instead of dropping what it does not know.
It never contains machine paths or application locations, the database key
or anything from the credential store, passwords, IPC tokens, the security
policy (importing it could weaken another computer's protection), runtime
state (such as the time of the last update check) or caches. Stored
credentials (the secrets modules use by name) are not exported, secrets or
descriptions: a module setting such as GitHub's `credential` carries only the
credential's *name*, and each computer stores its own secret. Module settings
a module declares machine-specific or sensitive are never exported, and are
dropped when a (hand-made) export carries them anyway. Exporting works the
same in both protection modes and asks for authentication first.

`crates/deckpilot-portability/tests/no_secrets_in_exports.rs` checks this
with marked values. It fills a store with credentials, machine-specific
module settings, machine paths, security settings and runtime state, then
asserts that none of them appear in the payload or the sealed archive (in
which not even profile names are readable). It also checks that importing
never adds or replaces a credential, even from a crafted export, that
exporting one profile contains nothing of the others, and that imported
copies get their own identifiers, so projects and active-project selections
never cross profiles. `tests/shared_variables.rs` does the same for shared
variables: sensitive values and defaults, credential secrets and values of
profiles not selected never appear in the payload or archive, and global
values only with the application settings.

A secret the user types into an ordinary text parameter of an action is
configuration like any other text and is exported with its profile. The
HTTP module refuses secret headers and query parameters written into a
workflow for this reason; credentials are the place for secrets.

### Importing

Imports are treated as untrusted input: the file size is limited (32 MiB),
the archive is authenticated, then the payload's structure, identifiers,
references and size limits are validated before anything is shown. The user
then sees a preview (profiles and conflicts, modules and their status,
unknown action types, resources to set up on this computer) and chooses to
merge (per-profile: import as a copy, replace or skip) or replace all local
profiles. The import is written in one transaction. Imported workflows do
not run, imported profiles are not activated, and this computer's resource
bindings are never overwritten. No module code runs during an import:
module settings are checked against the module's declared contract.
Shared variables are validated too: user definitions only (a definition
claiming to be a module's is refused), each key and value slot once, values
only for exported profiles and their own projects, of the declared type and
an allowed scope, never of a run. Local definitions are never replaced;
values that do not fit the local definition are skipped and reported, and
values of an imported copy follow its new profile and project ids.

## Known dependency advisories

Advisories that affect a dependency but cannot be fixed by an update yet,
with the reason they are accepted. Each one is re-checked when Tauri, wry,
tao or webkit2gtk is updated.

### glib 0.18: `VariantStrIter` unsoundness (GHSA-wrw7-89jp-8q8g, RUSTSEC-2024-0429)

- **Advisory.** In `glib` 0.15 to 0.19, the `Iterator` and
  `DoubleEndedIterator` implementations of `glib::VariantStrIter` pass an
  out-pointer as `&p` instead of `&mut p` to the variadic
  `g_variant_get_child`; optimized builds can ignore the write and then
  dereference a null pointer (a crash). Fixed in `glib` 0.20.
- **How DeckPilot gets it.** Linux only: `glib` 0.18.5 comes with the GTK 3
  stack of Tauri — `gtk` 0.18 and `webkit2gtk` 2.0.2, used by `tauri`,
  `tauri-runtime-wry`, `wry`, `tao` (also in the agent, for the tray),
  `muda`, `tray-icon` and `libappindicator`
  (`cargo tree -i glib --target all`). No DeckPilot crate depends on
  `glib` directly.
- **Why it is not updated.** Every current release of that stack requires
  `glib` 0.18: `webkit2gtk` 2.0.2 (pinned as `=2.0.2` by `wry` 0.57.2)
  requires `glib ^0.18`, and `tauri` 2.12.5, `tao` 0.37.2, `wry` 0.57.2,
  `muda` and `tray-icon` require `gtk ^0.18`. `glib` 0.18 has no patched
  release (0.18.5 is the last), and the `gtk` 0.19 bindings (which use
  `glib` 0.22) are not used by any `webkit2gtk` release. Reaching a fixed
  `glib` needs a new WebKitGTK binding upstream, not a change here.
- **Reachability.** The faulty code runs only through
  `glib::Variant::array_iter_str()`, which creates the iterator. Neither
  DeckPilot nor any crate in `Cargo.lock` calls it outside `glib`'s own
  tests (searched in the sources of every locked crate, including `gtk`,
  `gio`, `webkit2gtk`, `wry`, `tao`, `muda`, `tray-icon` and
  `libappindicator`). DeckPilot does not use GLib variants itself.
- **Assessment.** Accepted: not reachable in DeckPilot. The bug is
  undefined behaviour whose observed effect is a null-pointer crash; no
  attacker-controlled input reaches it. New code must not call
  `Variant::array_iter_str()` (or iterate a `VariantStrIter`) while
  `glib` 0.18 is in the lockfile. To re-check:

  ```sh
  cargo tree -i glib --target all --depth 0
  grep -rln 'array_iter_str\|VariantStrIter' crates apps tools
  ```

## Reporting a vulnerability

See [SECURITY.md](../SECURITY.md) for how to report a vulnerability
privately, the supported versions and the scope.
