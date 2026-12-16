# Application updates

DeckPilot updates itself from **GitHub Releases** of
`knittingcode/deckpilot`. Releases contain application binaries and update
metadata only. No profile, database, token or other user data is ever
uploaded.

The repository was renamed from `knittingcode/DeckPilot` to
`knittingcode/deckpilot` (a change of case only). The app's endpoints and
the download prefix it accepts keep the former spelling, which GitHub
still serves: installed builds up to 0.6.0-alpha.3 compare every package
URL in a manifest case-sensitively with
`https://github.com/knittingcode/DeckPilot/releases/download/`. The release
pipeline therefore writes exactly that prefix, pinned in
`tools/release-pipeline/common.sh` rather than taken from
`github.repository`, and a test keeps it equal to
`deckpilot_update::DOWNLOAD_PREFIX`. Newer builds accept the owner and
repository name in any case, but only for this one repository.

## Channels and discovery

Settings → Updates → *Update channel* chooses between two channels; the
default is **Stable**. The choice is stored on this computer only (it is
not part of exports).

| | Stable (default) | Pre-releases |
| --- | --- | --- |
| Offers | stable releases (`vX.Y.Z`) | the newest of pre-releases (`-alpha.N`, `-beta.N`, `-rc.N`) **and** stable releases |
| Where the app looks | `https://github.com/knittingcode/DeckPilot/releases/latest/download/latest.json` | GitHub's release list (`api.github.com/repos/knittingcode/DeckPilot/releases`), then the manifest of the chosen release |
| Manifest | `latest.json` of the latest release | `prerelease.json` of a pre-release, `latest.json` of a stable release |

Each release carries exactly one manifest, named for its channel:
`latest.json` in a stable release, `prerelease.json` in a pre-release
(`deckpilot-dev verify-release` refuses a release with the other one, and
the release workflow attaches only the right one). The channels are
isolated three times over:

1. GitHub's `latest` alias never points at drafts or pre-releases;
2. a pre-release has no `latest.json`, so even a pre-release marked
   "latest" by mistake offers nothing to stable installations (the download
   fails as "no update description");
3. the app refuses any pre-release version on the stable channel, whatever
   manifest announced it (the updater's version comparison,
   `Channel::accepts`).

On the pre-release channel, the app reads the release list (30 newest
releases), ignores drafts, tags that are not release tags and releases
whose GitHub pre-release flag disagrees with their tag, and takes the
highest version newer than the running one. It then reads that release's
manifest; the URL is built from the validated tag, never taken from the
list. Signatures, the signed version and the trusted download prefix are
checked exactly as on the stable channel. The list request is
unauthenticated (GitHub allows 60 per hour per address; the app checks at
most hourly).

**Moving between channels.** A pre-release user is offered the stable
release as soon as it is newer than the pre-release they run
(`0.7.0` > `0.7.0-rc.2`). Switching back to Stable never installs an older
version: the installation stays on its pre-release until a stable release
is newer. Changing the channel forgets an update found on the other
channel; it cannot change while an update is being checked, downloaded or
installed.

Each manifest lists one artifact per platform target (`darwin-aarch64`,
`darwin-x86_64`, `linux-x86_64`, `windows-x86_64`) and, on Linux, per
package type: the updater installs the same kind of package that is
installed (AppImage, `.deb` or `.rpm`; the latter two through the system
package tools, which ask for administrator authorization). Pre-releases
have no `.rpm` (RPM refuses `-` in versions); `.rpm` installations update
from stable releases only.

## Authenticity

- Every updater artifact is signed with a **minisign** key during the release
  build. The app downloads an artifact and verifies its signature against the
  public key compiled into the app (`DECKPILOT_UPDATER_PUBKEY` at build time)
  before installing. Checksums alone are not trusted.
- The signature's signed comment names the version the artifact was built
  for, and the app requires it to match the announced version
  (`requireSignedVersion`). The manifest itself is not signed; this binding
  prevents serving an older, validly signed release as a newer one. The
  release workflow checks it before a draft can be published.
- `requireSignedVersion` is enabled: the version is part of the signed data,
  so an old, genuinely signed artifact cannot be offered as a newer version
  (downgrade protection).
- Builds without a public key (development and self-built versions) report
  updates as "not configured" and never download anything.
- Before a release is published, CI verifies the generated `latest.json` and
  every artifact's signature with `deckpilot-dev verify-release`, and attaches
  `SHA256SUMS`.

The independent manifest and signature checks live in `crates/deckpilot-update`
and are covered by tests with a test-only key pair.

## Modes

| Mode                 | Behaviour                                                   |
| -------------------- | ----------------------------------------------------------- |
| Notify me (default)  | Shows that an update is available                           |
| Download, then ask   | Downloads in the background; installs after confirmation    |
| Install when idle    | Downloads and installs after 10 minutes without device input |

Automatic checks run while the configuration app is open, at a configurable
interval (6 hours to 7 days, default daily). Preferences are stored on this
machine only.

## Installing: app and agent together

The agent ships inside the application bundle, so an update replaces both
executables. The configuration app coordinates the installation:

1. download and verify the update;
2. wait while workflows run in the agent (`runningExecutions` in its
   status): automatic installation tries again later, and installing by hand
   says why it waits, so an update never ends a workflow silently. Agents
   before protocol 6 cannot report running workflows;
3. record the update in `update-intent.json` in the data directory (never
   in an installation directory): the version being replaced and the one
   being installed, the distribution channel, the configuration database's
   schema version (when the configuration is open) and the time. If it
   cannot be written, nothing is stopped or installed;
4. send `prepareForUpdate` to the agent. The agent finishes the request it is
   processing, blanks and
   releases the devices and exits. An agent from an older release that does
   not know this request is stopped with `shutdown` over protocol 1. The
   run loop ends with that request, so no workflow can start after it;
5. wait, for at most 15 seconds, until the agent's endpoint is closed **and**
   its instance lock (`agent.lock`) is free. The endpoint closes before the
   agent has finished, so the app takes the lock and releases it again at
   once to prove the agent is gone. This is checked even when no agent was
   connected, because an agent that is just starting holds the lock before
   it accepts connections. If either does not happen, nothing is installed
   and the intent is removed;
6. install. If installing fails, the previous version stays installed, the
   previous agent is started again, the intent is removed and the error is
   shown;
7. restart the application, which starts the new agent;
8. at the next start, the app reads the intent and compares it with what it
   finds (see [Recovery after an interrupted update](#recovery-after-an-interrupted-update)).

A running executable is never overwritten, and the old and the new agent
never run at the same time: the new one starts only after the lock was
free, and the lock lets only one agent run per data directory. After any
restart the app compares its version, and its distribution channel, with
the agent's (`AgentCompatibility`, see [compatibility.md](compatibility.md))
and offers to restart a mismatching agent, so mismatched agents are not left
running side by side. Restarting the agent from the app waits for the lock
the same way.

Release builds start only the agent next to their own executable. The
development variable `DECKPILOT_AGENT_BIN`, which names another agent, is
read by debug builds only; release builds do not contain it
(`crates/deckpilot-distribution/tests/release_build.rs` builds a release
binary and checks both that the name is absent and that setting it changes
nothing).

Only one check, download or installation runs at a time; a second attempt
is refused while one is in progress. A failed installation is reported as a
failure, the downloaded update stays ready to retry, and the agent is
started again (it opens a system-managed configuration by itself, or is
unlocked by the app). Restarting the agent from the app is refused while
workflows run unless the user confirms interrupting them; interrupted runs
are recorded as such in the history.

## When an update fails

Every failure says what failed, what state the installation is in and what
to do, followed by the updater's own detail, for example:

- *signature verification*: the package was discarded and nothing was
  installed. It is not retried from the cache; the next attempt downloads
  it again. Never install DeckPilot from another source because of it;
- *connection stopped responding* or *GitHub Releases could not be reached*:
  nothing was installed; a connection that sends no data for 60 seconds
  (30 seconds to connect) ends the check or download instead of keeping
  the updater busy;
- *installation failed*: the previous version is kept and the downloaded
  update stays ready to retry; an agent that was running is started again,
  and if that is not possible the message says to restart DeckPilot. If the
  updater could not put the previous version back (macOS), the message names
  the path of the kept copy;
- *administrator authorization was cancelled* (Linux packages, or an app in a
  folder that needs it): nothing changed.
- on Windows the system installer takes over and the app exits before it
  runs; if the installer is cancelled or fails, the installed version stays
  (Windows Installer rolls a failed installation back; not covered by the
  tests) and DeckPilot starts as before when opened again.

The phase always returns to idle or ready after a failure, so a new attempt
is possible right away. Every check result, download, installation and
failure is also appended to `updates.log` in the log directory (next to the
agent's logs; the logs window shows the directory), with the time and the
running version, so the cause of a failed update survives the restart. The
file holds versions, URLs, paths and error texts only, never keys or
configuration; it is kept below about 256 KiB (`updates.log.1` holds the
previous part).

## Recovery after an interrupted update

`update-intent.json` survives anything that ends the application during an
update: a crash, a power loss, or the Windows installer, which takes over
and exits the app. At the next start the app waits for its agent (it starts
it if none runs) and decides:

| What the app finds | Meaning | What happens |
| --- | --- | --- |
| It is the new version, and the new agent runs | The update completed | The intent is removed; `updates.log` records "update from X to Y completed" |
| It is still the previous version | The installation did not happen or was rolled back by the installer | The previous agent is started again (if it is not running); the message says the update did not complete and can be installed again; the intent is removed |
| It is the new version, but no agent of that version runs | The new agent failed to start | The message says so, where its log is, and what is safe about going back (below); the intent is kept, so the next start checks again |
| Neither version | DeckPilot was installed again by other means | The intent is removed |

An intent that cannot be read is logged and removed. Nothing here installs
or downgrades anything by itself.

## When rolling back is safe

Database migrations run forward only, and an older DeckPilot refuses a newer
database schema before writing anything
([data-model.md](data-model.md#compatibility-between-versions)). So the
database decides whether going back to the previous version is safe:

- **Up to a failed migration it is safe.** Until the new agent has upgraded
  the database, it has the previous schema. A migration that fails is
  rolled back as a whole (one transaction), so the database keeps the
  previous schema then as well. Reinstalling the previous version works
  with the data as it is.
- **After a successful migration it is not**, without a restore: the
  previous version refuses the upgraded database. Going back means
  restoring the verified encrypted backup made just before the migration,
  `backups/deckpilot-schema<old schema>-<time>.db` in the data directory,
  in place of `deckpilot.db` (with the agent stopped), and then reinstalling
  the previous version. Every change made after the upgrade is lost. The
  backup is encrypted with the same key, so the same password or system
  key opens it. Staying on the new version and waiting for a fix is always
  possible.
- When the new version uses the same schema as the previous one, going
  back is safe at any point.

The message after a failed start of the new agent says which of these
applies, from the schema recorded in the intent, the schema the new version
uses and, when the configuration is open, the database's current schema.
Where the current schema cannot be read (the configuration is locked) it
says that going back is safe only if the new agent never opened the
configuration. DeckPilot never rolls back by itself, never installs an
older version, and has no restore command yet: restoring a pre-migration
backup is manual (audit finding G7 in
[distribution/audit.md](distribution/audit.md); a guarded restore command is
a follow-up). The plugin database (`plugins.db`) migrates the same way,
forward only with its own backup.

## First launch after an update

Every start of the configuration app is recorded (`app_launches`). With the
default system-managed key an update needs no prompt; with a password, the
password is needed after the restart anyway. Users can additionally require
an authentication once after each update in Settings → Security (see
[security.md](security.md#locking-and-authentication)). The database is never re-encrypted
by an update. Schema upgrades are preceded by a verified encrypted backup.

A newer database is never opened by an older DeckPilot (see
[data-model.md](data-model.md#compatibility-between-versions)); the updater
never installs an older version than the running one.

## Verification status

| What | How | Status |
| ---- | --- | ------ |
| Manifest parsing, channel (no pre-releases, no downgrades), trusted URLs | `deckpilot-update` unit tests | automated |
| Channels: tag classification, stable never accepts a pre-release, the prerelease channel picks the newest published release of either kind and moves on to stable, drafts and mismatched flags ignored | `deckpilot-update` channel tests; `updates_tests.rs` against a loopback release list | automated |
| Each release carries only its channel's manifest | `deckpilot-dev verify-release` tests; release workflow | automated |
| Non-manifest responses (offline captive portal, empty, truncated JSON) | unit tests | automated |
| Signature verification: valid accepted; tampered, truncated, extended, zeroed, empty package rejected; signature by another key rejected; signed version bound to the announced one | unit tests with throwaway keys | automated |
| Install decisions: modes, idle device, running workflows (`agent_busy`) | policy unit tests | automated |
| Tampered update served to an installed build is rejected; the real update installs, replaces app and agent, restarts, and opens the same encrypted configuration | `tools/release-validation/update-test.sh` (local builds, throwaway updater key, loopback endpoint) | manual run on macOS |
| Keychain access kept across an update between two Developer ID signed builds | `update-continuity` workflow (CI signing identity, no notarization, throwaway updater key) | automated on demand |
| Update flow of the app against a loopback server with throwaway keys: a correctly signed update is downloaded; tampered, truncated, empty, foreign-key, malformed-signature and older-release-as-newer packages are rejected and discarded | `updates_tests.rs` in the desktop crate (real Tauri updater) | automated |
| Interrupted download (connection closed early, stalled connection, server error): fails within the read timeout, nothing partial is kept, the update stays offered and the next attempt starts over and succeeds | `updates_tests.rs` | automated |
| Failed check (captive portal, server error, stalled connection) leaves the updater usable | `updates_tests.rs` | automated |
| Installation into a throwaway installed copy (macOS app bundle, Linux AppImage): a running agent is stopped first and its instance lock is free before anything is replaced, app and agent are replaced together, the intent is recorded; a signed but uninstallable package leaves the previous version untouched, the update ready to retry, no intent, and says how to recover the agent; an agent that holds the lock without an endpoint blocks the installation | `updates_tests.rs` | automated on macOS and Linux; Windows installs through the system installer and is not run in tests |
| Update intent and start-up recovery: atomic writing, a damaged intent, completion, an update interrupted before installing (the previous agent is started again), a new agent that does not start (reported and kept), and when rolling back is called safe | `deckpilot-update` `intent` tests; `updates_tests.rs` (`recovery`, on every platform) | automated |
| The lock probe: a held lock is seen, a free one is released again at once | `deckpilot-ipc` `instance` tests | automated |
| `DECKPILOT_AGENT_BIN` absent from and ignored by a release build, honoured by a debug build | `crates/deckpilot-distribution/tests/release_build.rs` | automated |
| Package upgrade from the latest published release to this commit, on Linux: the release's .deb and AppImage checked (SHA256SUMS, updater signatures with the pinned key, latest.json), installed and run on an isolated profile with a fixture configuration (schema 13, changed by the release's agent over IPC); this commit's .deb installed over it with apt, its AppImage put in place of the release's; the profiles, the active profile and the update mode kept, this commit's schema, the upgrade recorded with a backup that opens with the same key, the agent answering at this commit's protocol; when the schema changed, the release's agent then refuses the upgraded data and changes nothing | `tools/ci/check-upgrade.sh`, Packaging workflow ("Upgrade from the release"; pull requests that change packaging, the storage or the updater, nightly, the release) | automated on Linux; Windows and macOS not run |
| Update between two published releases | an installation of one published release updated to the next by the in-app updater (not yet done) | not verified |

- Update discovery, manifest validation, signature verification, policy
  decisions and the agent stop/restart sequence are covered by automated
  tests.
- **An actual signed update has not yet been installed end to end between
  two published releases.** Releases have been published since 0.6.0 (see
  [releasing.md](releasing.md) and the
  [latest release](https://github.com/knittingcode/deckpilot/releases/latest)), but no installation
  of one has been updated to the next by the in-app updater and checked
  afterwards; the release smoke test only downloads the update and verifies
  its checksum and signature. What CI does check is the package upgrade
  from the latest published release to each commit's Linux packages (the
  row above): the data path of an update, without the updater's download
  and signature step, which an unsigned build of a commit cannot pass. Until it has been verified, the default mode stays "Notify
  me".
- Keychain continuity across a signed update has been verified on
  `v0.6.0-alpha.2` by the *Update continuity* workflow
  ([run 43606772522](https://github.com/knittingcode/deckpilot/actions/runs/43606772522)):
  two Developer ID signed builds with the same code identity, a tampered
  update rejected, the signed update from 0.5.0 to 0.5.1 installed, the
  configuration opened from the Keychain without a prompt before and after
  the update, and the data preserved and still encrypted.
