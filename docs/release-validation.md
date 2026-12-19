# Release validation

How a release candidate is validated before a release is published. Each
part says what is automated, what needs a person, and what the evidence is.
Only pushing a release tag (section 1) publishes anything, and it does so
automatically; nothing else here publishes a release or touches the release
signing keys.

## 1. Signed pre-release (CI)

A release tag runs the real release workflow: stage A builds, signs,
notarizes and checks everything into a **draft** release, and stage B
publishes it **automatically** once every check has passed again. Pushing
the tag is the authorization; there is no approval step and no later point
at which to stop the publication (see
[releasing.md](releasing.md#release-authorization)). A pre-release tag is
therefore a real, public pre-release, not a test. (The 0.5.0 test releases
used `vX.Y.Z-N` tags; those no longer start the workflow, see
[releasing.md](releasing.md#the-former-vxyz-n-test-tags).)

To validate signing and packaging **without publishing**:

- inspect the existing, unpublished `v0.6.0-alpha.2` draft (stage A ran end
  to end for it, see [releasing.md](releasing.md#status)); a `publish_only`
  run on its tag would publish it, so it is not a validation step;
- or run the packaging workflow (`.github/workflows/packaging.yml`), which
  builds and checks the Linux and Windows installers with a throwaway
  updater key, code-signs nothing and publishes nothing. macOS signing and
  notarization run only in the release workflow.

For a pre-release that is meant to be published:

1. Set the version to a pre-release version `<x.y.z>-alpha.N` newer than
   every existing `v*` tag, merge it to `main` and wait for the required
   checks on the merge commit
   ([releasing.md](releasing.md#a-release-command-by-command)).
   The MSI gets a numeric version computed by the tag gate (`<x.y.z>.N`). RPM
   does not accept `-` in versions, so pre-releases build `.deb` and the
   AppImage on Linux; final versions build all packages.
2. Tag that commit and push it with the pre-tag check, which refuses until
   the release gate would accept the tag
   ([releasing.md](releasing.md#the-pre-tag-check)):
   `tools/release-pipeline/pre-tag.sh 0.6.0-alpha.N <sha> --wait 60 --push`.
3. The workflow refuses to continue if the tag, its commit, versions, the
   required checks, release notes (a pre-release uses the notes of
   `0.6.0`), updater or Apple signing are not in order; the release then
   stays a draft. A tag with a pre-release suffix becomes a GitHub
   pre-release with only a `prerelease.json` manifest: installations on the
   stable channel never see it, and installations on the pre-release
   channel, which read the release list, are offered it once it is
   published (see [updates.md](updates.md#channels-and-discovery)).

Evidence to collect from the run and the draft:

- macOS jobs: the bundler's notarization log (`Finished with status
  Accepted`), the disk image's notarization (`notarize.sh`), and
  `verify-macos-app.sh` for the app, the updater archive and the disk image
  (strict signature, team, hardened runtime, no entitlements, agent
  identifier `io.github.knittingcode.deckpilot.agent`, `spctl`, `stapler`).
- `Verify artifacts and publish checksums`: every artifact verified against
  `DECKPILOT_UPDATER_PUBKEY`, including the signed version.
- Download the disk image from the draft (or the published pre-release) on a Mac and check it like a user
  would receive it: `spctl --assess --type open --context
  context:primary-signature -v <dmg>`, `xcrun stapler validate <dmg>`, then
  open it and start the app (Gatekeeper must not warn).

A draft is never visible to users. A draft that failed a check can be
discarded with `tools/release-pipeline/discard-draft.sh <tag>` (it refuses
published releases); a published release is permanent.

## 2. Update between two versions (local, reproducible)

`tools/release-validation/update-test.sh <work-dir>` (macOS) builds two
versions from the current commit (default `0.5.0` → `0.5.1`), signs their
updater artifacts with a throwaway key and compiles them with a loopback
update endpoint (`DECKPILOT_UPDATE_ENDPOINT`, build time only, `http://127.0.0.1`
only). It then:

1. serves a **tampered** update: it must be rejected; the installed version
   and its agent keep running;
2. serves the real update: the installed app finds it, downloads it, verifies
   its signature (including the signed version), stops the agent, replaces
   itself, restarts, starts the new agent, and opens the same encrypted
   configuration (profiles, active profile and project are compared).

The configuration is password protected (the development fixture password)
and isolated in `<work-dir>`; the script unlocks the agent as a user would by
typing the password (`deckpilot-dev validation unlock`). The two builds take
a while (release profile). Windows of the test app appear on screen.

`KEY_MODE=system` tests the default protection: the old version's agent
creates the configuration with a random key in the Keychain, a restart of app
and agent must open it from the Keychain, and after the update the new agent
must open it from the Keychain without any prompt. Keychain access is bound
to the code identity, so this mode needs both builds signed with the same
Developer ID (`APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`,
`APPLE_SIGNING_IDENTITY`); the builds are never notarized. The *Update
continuity* workflow (`.github/workflows/update-continuity.yml`) runs it on a
macOS runner with a temporary keychain: no Apple submission, no release,
nothing public. It runs only when started by hand on a release tag, in the
`production-release` environment (no approval step: it has no required
reviewer, and only administrators can create `v*` tags):
`gh workflow run "Update continuity" --ref v<version>`, never on pull
requests or branches:
it builds the app (dependency installation, build scripts) in the job that
holds the certificate, so it runs only for a reviewed ref, without
restoring caches of other workflows.

No workflow that pull requests trigger holds a signing secret. The
required check *Updater signing keys match* (*Signing check* workflow) uses
none: it checks the pinned public key `.github/updater.pub` against the
variable and runs `updater-key-pair.py` on committed throwaway keys, with
the pull request's own scripts. The real updater key meets
`updater-key-pair.py` in the release's `prepare` job; the Developer ID
certificate and the API key meet `apple-certificate.sh` and
`apple-api-key.sh` in the *Apple signing check* — both in
`production-release`, on a tag of a reviewed `main` commit, with a sparse or
pinned checkout and nothing installed before the check.

## 3. Stream Deck MK.2 (physical device)

`deckpilot-dev hardware-test` is the reproducible procedure: it starts its own
agent on an isolated data directory (`.dev/hardware-test`) with test profiles
whose keys are labelled `A1`…`A15` and `B1`…`B15` and log every press and
release, then checks discovery, the model, every key, images, brightness,
profile and project switching, unplugging, an agent restart and multiple
devices. Keys are pressed in the order of their labels, so a key whose image
and input index disagree (rotation or mirroring) fails the test; it also asks
where A1, A5 and A15 are and whether the keys are black once the agent
stopped, asking where only a person can judge. It refuses to start while
other programs may hold the device (quit `make up` and the Elgato app first)
and writes `report.md`. `--mock` runs it against a simulated MK.2 to check
the procedure itself (CI does this on Linux); that is not a hardware test.
`deckpilot-dev hardware-effects` does the same for gestures, Run in terminal
and its key effects. [Physical hardware QA](hardware-qa.md) has the plan's
steps (H01–H12), how both tools isolate and clean up, and how to read their
reports.

The same steps by hand, with DeckPilot installed (or `make up` with
`--devices none`):

| # | Step | Expected |
| - | ---- | -------- |
| 1 | Connect the MK.2 by USB (Linux: udev rule installed) | Connected Devices lists it with its serial; the tray shows it |
| 2 | Activate a profile with an MK.2 layout | Key images appear within a second; the active page is shown |
| 3 | Press and release a key bound to an action | The action runs once; a workflow summary appears for failures |
| 4 | Switch profiles (app and tray) | Layout and images change; no restart |
| 5 | Switch projects (key bound to `projects.cycle`) | The active project changes, the key shows it at once, and it persists after a restart |
| 6 | Change brightness in the app | The device follows immediately and keeps it after reconnecting |
| 7 | Unplug, wait, plug in again | "Disconnected", then the same layout and page again within ~2 s |
| 8 | Restart the agent (tray → Quit, start DeckPilot) | Images return; profile, project and brightness are restored |
| 9 | Close the configuration app | Keys keep working; the agent keeps running |
| 10 | Lock DeckPilot (Settings → Security → Lock now) | Keys show "Locked" and run nothing; unlocking restores them |
| 11 | Sleep the computer with auto-lock "when the computer sleeps" | After waking, the device shows "Locked" |

Record the DeckPilot version, operating system, MK.2 firmware, the serial
as the tools write it (hashed, `sn:…`) and the result of each step. Hardware has **not** been tested by the project yet.

### Physical MK.2 checklist

These points are covered only by simulated devices and unit tests so far,
and need a real MK.2 on each operating system. "Step" is the step of
`deckpilot-dev hardware-test` that checks it; manual steps refer to the
table above.

| # | Check | hardware-test step | Manual |
| - | ----- | ------------------ | ------ |
| 1 | The device is discovered by serial number and opened (no conflict with the Elgato app; Linux udev rule, macOS Input Monitoring, Windows built-in HID driver) | Device discovery, Model detection | 1 |
| 2 | Key images are upright and not mirrored, A1 top left, A5 top right, A15 bottom right | Key images and text | 2 |
| 3 | Pressing the keys in label order reports the same order (images and input agree on key indices 0–14) | Key press and release (in label order with #67; any order before) | 3 |
| 4 | Each press and release is reported once; key input arrives at all (input report `0x01`) | Key press and release | 3 |
| 5 | Full key images arrive intact and a full redraw is quick enough (image reports `0x02 0x07`, 1016-byte pages) | Key images and text, Profile switching | 2, 4 |
| 6 | Brightness changes visibly at 10 % and 100 % (feature report `0x03 0x08`) | Brightness | 6 |
| 7 | Unplugging is reported as a disconnect; replugging restores the page, images and brightness | Unplug and replug | 6, 7 |
| 8 | Keys are black after the agent stops, and stale images are replaced when it starts | Keys cleared on stop (#67), Agent restart | 8 |
| 9 | Two MK.2s at once: both discovered, own pages, no cross-talk | Multiple devices | — |
| 10 | Icons, live key states and key-started workflows look and behave as in the simulated tests | — (not part of the procedure) | 2, 3 |

The page part of check 7 needs #62. Checks 4 and 5 matter in particular
for the protocol implementation in #55 (held until it passes this
checklist); `main` drives the device through `elgato-streamdeck`.

## 3a. macOS Dock and window lifecycle (installed app)

Automated on every macOS package check (`tools/ci/check-macos-dock.sh`):
the bundled agent never registers as a Dock application (from its first
moment, and a second agent stops at the lock without appearing), and the
app registers as one when launched. The rest needs a person, because it
clicks the window's close button, the tray and the Dock. On the **installed,
signed** app (not a development build), with the agent's tray icon visible:

| # | Step | Expected |
| --- | --- | --- |
| 1 | Open DeckPilot from Finder | window shown, DeckPilot in the Dock, one tray icon |
| 2 | Click the red close button | window gone, **icon leaves the Dock**, tray icon stays; `pgrep -fl deckpilot` still lists the app and one agent |
| 3 | Tray › Open DeckPilot | the same window returns (no password prompt if it was unlocked), icon back in the Dock |
| 4 | ⌘W | as step 2 |
| 5 | Spotlight: "DeckPilot", Return | as step 3 |
| 6 | Finder › Applications › DeckPilot (double click), after closing again | as step 3; still one window |
| 7 | Repeat 2–6 five times | never a second window, Dock icon, tray icon or agent (`pgrep -fl deckpilot-agent`: one) |
| 8 | Settings › Background Agent › Restart agent | the window stays, reconnects; one tray icon |
| 9 | With the window closed: restart the agent from the tray, then Open DeckPilot | window returns; Dock follows |
| 10 | ⌘Q (Quit DeckPilot UI) | window and Dock icon gone, app process ends, agent and tray icon stay |
| 11 | Tray › Quit DeckPilot | app (if running) and agent end, tray icon gone |
| 12 | Log out and in (agent starts at login) | tray icon only, **no Dock icon at any moment** |
| 13 | Install an update from the app | after the restart the window is back, Dock and tray as in step 1 |

Record the macOS version and the result of each step in the release notes
of the validation run.

## 4. Windows and Linux

Automated: CI builds and tests on Windows and Linux; it builds the Linux
`.deb` and `.rpm` and the Windows NSIS and MSI installers with the release
configuration and checks their contents (bundled agent, udev rule, desktop
entry); test releases build every package and verify every updater
signature. Manual checks on real machines:

| Platform | Check |
| -------- | ----- |
| Windows | NSIS and MSI install DeckPilot and `deckpilot-agent.exe` side by side; SmartScreen warns (not Authenticode signed) |
| Windows | First start creates the configuration with the key in Credential Manager (`DeckPilot` entries, local persistence); restart and sign-in open it without a prompt |
| Windows | The agent starts at sign-in (autostart registry entry) and the tray icon appears |
| Windows | An update stops the agent before the installer replaces the executables, and DeckPilot starts again afterwards |
| Linux | `.deb`/`.rpm` install the app, the agent and `/usr/lib/udev/rules.d/70-deckpilot-streamdeck.rules`; a Stream Deck plugged in before the installation works without root and without replugging (the postinst reloads udev and triggers Elgato devices only) |
| Linux | With GNOME Keyring or KWallet: the key is stored in the login collection; without a Secret Service, setup explains it and offers a password |
| Linux | The agent starts at login (XDG autostart); the tray icon needs AppIndicator support |
| Linux | AppImage updates in place; `.deb`/`.rpm` updates ask for administrator authorization |

## 4a. Checks for 0.16.0 (devices, agent lifecycle, installers)

0.16.0's device states, reconnect backoff, agent restart, single instance
and tray fallback are verified with simulated devices and in CI only.
**None of the checks below has been performed yet.** Use the packages of
the release-candidate commit (the *Packaging* workflow's artifacts of that
commit on `main`, built like the release's and, like the release's,
unsigned on Windows and Linux) and a fresh test user or a backup of the
data folder. Nothing here resets or re-binds a USB device or changes
system security settings; the only system file touched is DeckPilot's own
udev rule, put back at the end.

Before and after each Linux check, save `deckpilot-agent diagnose --json`
(read-only, redacted) with the result.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | Ubuntu 24.04, MK.2 direct | `.deb` of 0.15.0 installed and configured (profile, project, a few keys) | Install the 0.16.0 `.deb` over it with the MK.2 plugged in; do not replug | Profiles, active profile and project kept; `backups/deckpilot-schema13-*.db` next to `deckpilot.db` and `.backups/plugins-schema6-*.db` next to `plugins.db` |
| 1b | Ubuntu 24.04, fresh install | No DeckPilot installed (`/usr/lib/udev/rules.d/70-deckpilot-streamdeck.rules` absent), MK.2 plugged in | Install the 0.16.0 `.deb`; do not replug | The device works without replugging (the postinst reloads udev and triggers Elgato devices only) |
| 2 | Ubuntu, permission denied | `sudo mv /usr/lib/udev/rules.d/70-deckpilot-streamdeck.rules ~/`, `sudo udevadm control --reload-rules`, replug | Open the app | "No permission", not "Disconnected"; the one-time guide shows the udev fix; moving the rule back, reloading and replugging makes it Connected |
| 3 | Ubuntu, busy | MK.2 connected | Hold the device open from a second program you normally use with it | "In use by another program" where the system reports the device busy; otherwise record what is shown |
| 4 | Ubuntu, MK.2 behind the ThinkVision P49w-30 hub | MK.2 in the monitor's hub | Watch for 10 minutes; unplug and replug the hub's upstream cable once | While `lsusb` lists `0fd9:0080` without a `/dev/hidraw*`: "On USB, not usable" and the hub guide, and no open attempts in the agent log. Once the HID interface is back but the device fails to open or drops: a "cannot open device" warning once per distinct error (`retry_in_ms` 2000; later retries are not logged at the default level), and no reopen every 2 s: the device list does not cycle between Connected and Disconnected every 2 s; after 3 short connections, the warning "device keeps disconnecting soon after it connects…" and no redraw flood |
| 5 | Any, disconnect and reconnect | MK.2 on a non-default page and brightness | Unplug, wait 5 s, replug; then Refresh devices | Back within ~2 s with the same page, layout and brightness; no action runs |
| 6 | Any, agent crash | App open, agent started by the app (not at login) | `pkill -KILL deckpilot-agent` (Windows: `taskkill /F /IM deckpilot-agent.exe`) four times within 10 minutes, waiting for it to return each time | Restarted after about 1, 5 and 30 s, locked until the app unlocks it; after the fourth, "DeckPilot agent stopped" with Restart; tray Quit is never followed by a restart |
| 7 | Ubuntu GNOME without an AppIndicator extension | Extension disabled, log out and in | Start DeckPilot | No tray icon; Settings › Background Agent and › Devices show the no-tray notice; **Stop background agent** stops it |
| 8 | Ubuntu GNOME with the extension; KDE Plasma | — | Start DeckPilot | Tray icon, no notice; tray Quit works |
| 9 | Windows 11 and Ubuntu, release build | App installed | Start it twice; quit, then double-click the launcher quickly during startup | The second start brings the open window (or the password prompt) to the front; exactly one main window |
| 10 | Fedora | `.rpm` of 0.15.0 installed and configured | `sudo dnf install` the 0.16.0 `.rpm` | As check 1 (the `.rpm` upgrade is not run in CI) |
| 11 | Windows 11 | MSI, and separately NSIS, of 0.15.0 installed and configured | Run the 0.16.0 installer of the same kind over it | SmartScreen warns (unsigned); the agent is stopped before files are replaced; data, autostart and the Credential Manager key kept; app and agent at 0.16.0 |
| 12 | macOS, signed in-app update | 0.15.0 from its release, configured | After 0.16.0 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.16.0. *Update continuity* on the tag covers the keychain part before publication (section 2) |
| 13 | Any | — | Look at the no-tray notice, the device guide and Export diagnostics… in English and Polish | Text fits, no clipped buttons; Export shows the content before saving |

Record the OS version, package, device firmware and result of each check
in the release's validation notes. Check 12 can only run after
publication; every other check can run on the release-candidate packages
before the tag.

## 4b. Checks for 0.17.0 (terminal sessions, interactive workflows, Projects, installers)

0.17.0's terminal sessions, interactive workflows, bundled plugin catalog,
Projects 0.2.0 and Windows uninstall fix are verified by automated tests and in CI only. **None of the checks
below has been performed yet.** Use the packages of the release-candidate
commit (the *Packaging* workflow's artifacts of that commit on `main`;
unsigned on Windows and Linux, like the release's) and a fresh test user
or a backup of the data folder. Allow only programs you would run
yourself; nothing here needs administrator rights.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | macOS and Ubuntu 24.04 | 0.17.0 installed, Terminals page open, no allowed executables | New session with program `/bin/sh`, argument `-c`, argument `printf 'Type TAK: '; read a; echo "got $a"` | The start is refused as not allowed and the dialog offers **Allow and start** for `/bin/sh`; after it, Settings › Modules › Terminal lists exactly that file, the session asks, typing `TAK` and Enter prints `got TAK` and the exit |
| 2 | macOS and Ubuntu | `python3` allowed | New session: `python3`, `-c`, `import getpass; print(len(getpass.getpass()))` | The page says the program waits for hidden input; text typed into the hidden field is sent with Enter, never shown in the terminal, and the program prints its length |
| 3 | macOS and Ubuntu | `/bin/sleep` allowed | Start `sleep 600`; **Interrupt (Ctrl+C)**; start it again, **Stop** and confirm | Ctrl+C ends it with its signal; Stop ends it and what it started; **Remove** takes ended sessions off the list |
| 4 | macOS and Ubuntu | A session running (check 3, without Stop) | Close the window, reopen it from the tray | The session is still listed, running, with what it printed before |
| 5 | macOS and Ubuntu | — | Add `/usr/bin/sudo` to the allowed executables by hand; start it | Refused as never allowed (`terminal.denied`); no **Allow and start** |
| 6 | macOS and Ubuntu | A key with *Run in terminal* (program bound on this computer and allowed) | Press it with *Allow keys to start terminal sessions* off, then on | Off: the action fails, no session; on: a session starts, the page selects it when open, a notification with **Open** on any other page |
| 7 | macOS and Ubuntu | After checks 1–6 | Read `terminal-audit.jsonl` in the log folder | One line per start, refusal, interrupt, stop and exit; no arguments, no typed or hidden input, no output |
| 8 | Windows 11 | 0.17.0 installed | Look for Terminals; press a *Run in terminal* key from an imported profile | Terminals is not in the rail; the key fails (terminal sessions are not available on Windows yet); nothing starts |
| 9 | Any, fresh install | New test user, no DeckPilot data | Marketplace › Discover, search "Projects"; **Install**, then turn it on | Projects is listed with **Install**; after the install the permission review opens; projects work after the consent; nothing was installed before **Install** |
| 10 | Any, release build | A project with a repository | Settings; the project's Repositories | No Settings › Connections, no **Link remote…**, no empty Remotes section |
| 11 | Windows 11 | NSIS setup of 0.17.0 installed, agent set to start at sign-in | Uninstall from Settings › Apps | The `DeckPilot Agent` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` is gone; the data folder stays. With the MSI installed next to it, its entry stays |
| 12 | macOS, signed in-app update | 0.16.0 from its release, configured | After 0.17.0 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.17.0 |
| 13 | Any | — | Look at the Terminals page, the New session dialog, the workflow editor's problem list, Pending tasks and the Question, Checklist and Wait settings in English and Polish | Text fits, no clipped buttons |
| 14 | Any, upgrade | 0.16.0 installed and configured (profiles, a project, workflows) | Install 0.17.0 over it | Profiles, active profile, project and workflows kept; `backups/deckpilot-schema16-*.db` next to `deckpilot.db`; the plugin store is not migrated |
| 15 | Any | 0.17.0, the example `docs/examples/daily-scrum.workflow.json` imported or rebuilt | Run it; answer *Yes*, choose a project, tick one item | A notification says it waits; Workflows › Pending tasks shows the question; the canvas marks the waiting node "Waiting for you"; after each answer the run continues; the history never shows the answers |
| 16 | Any | A run paused at the checklist (check 15) | Quit the app; then stop the agent (tray Quit) and start DeckPilot again; then restart the computer | After each step the run is still in Pending tasks with its ticks; ticking the rest continues it once |
| 17 | Any | A workflow with a Wait of 1 minute, on a key | Press the key; press it again while it waits; quit DeckPilot from the tray for 2 minutes, then start it | The second press is refused (the workflow is paused); after the restart the overdue wait continues by itself |
| 18 | Any | A paused run | Edit the workflow, then look at Pending tasks; cancel the run from the run history | Pending tasks says the run continues with the version it started with; Cancel ends it and it leaves Pending tasks |
| 19 | Any, upgrade | 0.16.0 with Projects 0.1.1 turned on and a project with two repositories | Install 0.17.0; open Marketplace › Installed; put `{{ projects.current.repository.name }}` and `{{ projects.current.repositories.<key>.remote.defaultBranch }}` in key titles | Projects is 0.2.0, still on, no permission review; the keys show the default repository's name and the branch; a title with `.path` or `.remote.url` never shows the folder or the URL |
| 20 | Any, upgrade | 0.16.0 whose Projects migration installed Projects 0.1.1 but was not cut over: its consent declined in Settings › Logs & Diagnostics | Install 0.17.0 and start it | Projects is 0.2.0 after the start; the migration still waits for consent in Settings › Logs & Diagnostics (Retry); nothing was granted or cut over without it |

Record the OS version, package and result of each check in the release's
validation notes. Check 12 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## 4c. Checks for 0.18.0 (repository IDEs, the Projects page, Projects 0.3.0)

0.18.0's repository IDE settings, the Projects page's Open, Run and Move
up/down, plugin API 1.13 and Projects 0.3.0 are verified by automated
tests and in CI only (IDE launches are recorded, never started). **None of
the checks below has been performed yet**; in particular the owner's
acceptance on real hardware (check 1) is **not yet done**. Use the
packages of the release-candidate commit (the *Packaging* workflow's
artifacts of that commit on `main`; unsigned on Windows and Linux, like
the release's) and a fresh test user or a backup of the data folder.
Allow only programs you would run yourself; nothing here needs
administrator rights.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | macOS, physical Stream Deck, PhpStorm and VS Code installed (**owner's acceptance, not yet done**) | 0.18.0, Projects 0.3.0 on with `resources:open` allowed; projects PLG (CMS, SCRIPTS, WWW), FRG (SCRIPTS, WWW) and Shared (CMS) set up on the Projects page, each repository with its own folder (one with a space and Polish letters) and a remote URL typed by hand; PLG/WWW in PhpStorm, FRG/WWW in VS Code, the others the system default; keys *Next project*, *Previous project* and *Open repository* `www` | Press Next and Previous through all three; with PLG active press Open `www`; with FRG active press it; with Shared active press it; quit DeckPilot and the agent and start again | Next cycles PLG → FRG → Shared → PLG, Previous the other way; PLG's `www` folder opens in the real PhpStorm, FRG's in the real VS Code; Shared fails with "WWW is not configured for Shared"; after the restart the same project is active |
| 2 | macOS, Ubuntu 24.04, Windows 11 | PhpStorm and VS Code installed the usual way (JetBrains Toolbox or the installer; VS Code's installer, snap or `.deb`) | Edit a project, choose PhpStorm, then VS Code for a repository | The page says where each is installed; with one uninstalled it says it was not found and offers **Choose…** |
| 3 | Any | A repository with *System default* and one with a chosen program (a `.app` on macOS, a Toolbox script on Linux, `phpstorm64.exe` on Windows) and an argument | **Open** each | The first opens in Finder, the file manager or Explorer; the second in that program with the folder, the argument passed as given |
| 4 | Any | A repository whose folder has a space and non-ASCII letters, with a working folder `public` | **Open** | The IDE opens `…/public` of that folder |
| 5 | Any | A repository whose folder was moved away; a repository with PhpStorm on a computer without PhpStorm | **Open** each, in English and Polish | The folder is reported missing; PhpStorm is reported not found; nothing starts |
| 6 | macOS and Ubuntu | A repository with a command `composer` `install` (or any program you allow), not yet allowed | **Run** | The page offers **Allow and start** for the program's file; after it a Terminal session runs in the repository's working folder and Terminals lists it |
| 7 | Windows 11 | A repository with a command | Look at **Run** | Disabled, with the reason that Terminal sessions are not available on Windows yet |
| 8 | Any | Three projects | **Move down** / **Move up** with the keyboard only (Tab, Enter); then Next on a key | The order changes and Next follows it; dragging still works |
| 9 | Any, upgrade | 0.17.0 with Projects 0.2.0 turned on and projects with repositories | Install 0.18.0; open Marketplace › Installed › Projects; press *Next project*, then *Open repository*; allow "open resources"; press it again; take "open resources" back and press both keys | Projects is 0.3.0, still on, "open resources" listed as not granted; Next works; Open repository is refused until "open resources" is allowed, then opens; after taking it back only Open repository is refused, Projects stays on; no other permission changed; `backups/deckpilot-schema17-*.db` next to `deckpilot.db` |
| 10 | Any, upgrade | 0.17.0 with Projects 0.2.0 turned off | Install 0.18.0; turn Projects on | Projects is 0.3.0 and still off after the update; it turns on with the permissions it had, "open resources" still not allowed |
| 11 | Any, fresh install | New test user | Marketplace › Discover, search "Projects"; **Install**, turn it on | Projects 0.3.0 is offered; the permission review lists "open resources"; nothing was installed before **Install** |
| 12 | Any | A project with IDE programs, arguments and commands | Export the profile; import it on another test user | The file has the IDE kinds and working folders, no programs, arguments or commands; the import has none either |
| 13 | macOS, signed in-app update | 0.17.0 from its release, configured | After 0.18.0 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.18.0 |
| 14 | Any | — | Look at the project form (IDE, program, arguments, working folder, commands, Open, Run, Move up/down) in English and Polish | Text fits, no clipped buttons |

Record the OS version, package and result of each check in the release's
validation notes. Check 13 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## 4d. Checks for 0.19.0 (project variables, decision workflows, Meeting ended)

0.19.0's project variables, decision workflows (revisions, drafts, Run
command, Interactive terminal, workflow files, test runs) and the
*Meeting ended (manual)* key are verified by automated tests and in CI
only, with fixture data: a stand-in `bonprix` and
`https://jira.example.test`. **None of the checks below has been performed
yet**; in particular the owner's acceptance on real hardware (checks 1
and 2) is **not yet done**. Use the packages of the release-candidate
commit (the *Packaging* workflow's artifacts of that commit on `main`;
unsigned on Windows and Linux, like the release's) and a fresh test user
or a backup of the data folder. Allow only programs you would run
yourself; nothing here needs administrator rights. Never point a check at
a production JIRA or a corporate system: set the JIRA base URL as a
project variable.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | macOS, physical Stream Deck, the real `bonprix` (**owner's acceptance, not yet done**) | 0.19.0, Projects on; projects FRG, PLG and Shared; Projects › Variables: `command` (command) with default `bonprix status`, FRG's own value `bonprix start --frg`, PLG's `bonprix start --plg`, Shared none; `bonprix` allowed in Settings › Modules › Terminal; a key *Run in terminal* with Command `{{ projects.current.command }}` | With FRG, PLG and Shared active in turn, press the key; change the default to `bonprix status --short`; remove FRG's own value; quit DeckPilot and the agent and start again | FRG runs `bonprix start --frg`, PLG `bonprix start --plg`, Shared `bonprix status` (the session's command line and the audit show only the program); the default change reaches Shared only; FRG then uses the default; after the restart the same project is active and the values are kept |
| 2 | macOS, physical Stream Deck, the real `bonprix`, JIRA base URL of a test project (**owner's acceptance, not yet done**) | 0.19.0; the "After Meeting" workflow on a key: a question CoreDev/Scrum/HR; CoreDev runs `bonprix tasks list` and offers its tasks in a Choice, asks the minutes spent, builds `{{ projects.current.jira_base_url }}/browse/<task>` and asks to open it, then a checklist; Scrum and HR end; *Meeting ended (manual)* on another key as the workflow's trigger | Press *Meeting ended*; answer CoreDev, pick a task, enter 30, confirm the link, tick the checklist; run it again choosing Scrum, then HR; press *Meeting ended* twice quickly | The first time `bonprix` runs, DeckPilot asks to allow it (that exact file); the Choice lists the tasks `bonprix` printed; the link opens the chosen task of the test project; Scrum and HR never run `bonprix`; the second quick press starts no second run; the audit log names `bonprix` only, never its arguments or output |
| 3 | Any | A project variable of each type (text, number, yes/no, command, secret reference to a stored credential) with a pattern on the text | Give a project its own value, an empty own value and a value the pattern refuses, in English and Polish | Own values and the empty value are kept and shown as the value in use; the refused value says why; the secret shows only the credential's name |
| 4 | Any | A workflow using `{{ projects.current.command }}` in Run command, started with FRG active and paused on a question | Switch to PLG; quit DeckPilot and the agent; start again; answer | The paused run continues with FRG's command; a new run uses PLG's |
| 5 | Any | A shared variable or project variable whose value has a line break, used in Run in terminal's arguments | Press the key | The run fails with a message about the line break; no program starts |
| 6 | Any | A workflow with Run command `bonprix` (or any program you allow), *Allow running commands* off in Settings › Modules › System | Run it; turn the setting on; run it; allow the program; run it again | Refused while off; then a Pending task asks to allow exactly that file; afterwards it runs without asking; the output is not in the run history |
| 7 | macOS and Ubuntu | A workflow with Interactive terminal running a program you allow | Run it; end the program in the terminal; run it again and choose to go on while it runs | The run waits until the session ends and continues with its exit code; going on early continues without one |
| 8 | Windows 11 | A workflow with Interactive terminal | Open it in the editor; run it | The palette and the inspector say terminal sessions are not supported on Windows; the run fails at that step (0.19.x, and every release until Windows sessions are enabled: section 4f) |
| 9 | Any | A saved workflow | Edit it and **Save as draft**; run it from a key; **Publish**; open revision 1 and **Restore**; turn the workflow off and press its key | The key runs the published revision until the draft is published; Restore publishes revision 1's content as a new revision; turned off, the key starts nothing and the list marks it "(off)" |
| 10 | Any | A workflow with Run command and a project variable | Export the workflow to a file; import it on another test user | The file has no program, arguments or secrets; the import is a draft, its triggers paused, and the editor lists the commands to set, missing actions and project variables; nothing runs until it is published |
| 11 | Any | A workflow paused on a question, then on a step that opened a link | **Back** on the first; try **Back** after the link opened; **Cancel** | Back returns to the previous question; after the link it is disabled with the reason; Cancel ends the run |
| 12 | Any | A workflow with Run command | **Test run** with a mock result, real side effects off | The path and values are shown (sensitive ones masked); no program runs |
| 13 | Any, upgrade | 0.18.0, configured with projects and workflows, a run paused on a question | Install 0.19.0; answer the paused run; open each workflow's revisions | The run continues; every workflow has revision 1; `backups/deckpilot-schema18-*.db` next to `deckpilot.db`; 0.18.0 refuses the upgraded database without changing it |
| 14 | macOS, signed in-app update | 0.18.0 from its release, configured | After 0.19.0 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.19.0 |
| 15 | Any | — | Look at Projects › Variables, the new workflow nodes' inspectors, the Revisions panel and Pending tasks in English and Polish | Text fits, no clipped buttons |

Record the OS version, package and result of each check in the release's
validation notes. Check 14 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## 4e. Checks for 0.19.1 (Run in terminal with project variables)

0.19.1's fix (a reference typed into Run in terminal's Arguments is saved
as a variable; a 0.19.0-saved literal reference is refused with *Use as
variables*) and the shell opt-in (*Shells that may receive values from
variables*, `variableShellAllowList`) are verified by automated tests and
in CI only, with fixture data: the bundled Projects plugin and a stand-in
`bonprix` script that prints the arguments it received. **None of the
checks below has been performed yet**; in particular the owner's
acceptance on real hardware (check 1) is **not yet done**. Use the
packages of the release-candidate commit (the *Packaging* workflow's
artifacts of that commit on `main`; unsigned on Windows and Linux, like
the release's) and a fresh test user or a backup of the data folder.
Allow only programs you would run yourself; nothing here needs
administrator rights.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | macOS, physical Stream Deck, the real `bonprix` (**owner's acceptance, not yet done**) | 0.19.1, Projects on; projects PLG, FRG and Shared; Projects › Variables: `start_command` (text) with default `bonprix status`, PLG's own value `bonprix start --plg`, FRG's `bonprix start --frg`, Shared none; `bash` and `bonprix` allowed in Settings › Modules › Terminal, *Allow keys to start terminal sessions* on; a key *Run in terminal* with Program `bash` and Arguments `-lc` and `{{ projects.current.start_command }}` (typed, not picked), *Shells that may receive values from variables* empty | With PLG active, press the key; add `bash` to *Shells that may receive values from variables* (confirm the warning); with PLG, FRG and Shared active in turn, press the key | Typed, the reference is saved as a variable: the field shows each value for the active project and `Runs with -lc "bonprix start --plg"`; without the opt-in the run is refused before anything starts and the message names the setting; with it, PLG runs `bonprix start --plg`, FRG `bonprix start --frg`, Shared `bonprix status` (the Terminals page shows `-lc "bonprix start --plg"` as two whole arguments; the audit names only the program) |
| 2 | Any | 0.19.0: a key *Run in terminal* with Program `bash`, Arguments `-lc` and `{{ projects.current.start_command }}` typed as text (saved literally by 0.19.0); then install 0.19.1 | Press the key; open the action; choose **Use as variables**; save; press it again (with `bash` opted in as in check 1) | The first press is refused before anything starts (`terminal-literal-reference`), the message names the reference and says to use *Use as variables*; the editor shows the warning with **Use as variables**; after converting it, the run gets the project's value |
| 3 | Any | Check 1's key with `bash` opted in; a project whose own `start_command` is empty (or only spaces) | Activate that project; press the key | Refused before anything starts (`terminal-empty-value`), naming the variable; no program starts |
| 4 | Any | Check 1's key with `bash` opted in; a sensitive variable used as the second argument instead of `start_command` | Press the key | Refused before anything starts (`terminal-sensitive-value`); the message does not contain the value |
| 5 | Windows 11 | 0.19.1; a key *Run in terminal* as in check 1 | Press the key; open Settings › Modules › Terminal | Refused: "terminal sessions are not available on Windows yet"; the Terminal module is shown as unavailable; nothing starts (0.19.1 only; section 4f for the release that turns sessions on) |
| 6 | Any, upgrade | 0.19.0, configured with projects, variables and workflows | Install 0.19.1 | No migration and no new backup; the same configuration; app and agent at 0.19.1 |
| 7 | macOS, signed in-app update | 0.19.0 from its release, configured | After 0.19.1 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.19.1 |
| 8 | Any | — | Look at Arguments with references, the *Use as variables* warning and Settings › Modules › Terminal in English and Polish | Text fits, no clipped buttons |

Record the OS version, package and result of each check in the release's
validation notes. Check 7 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## 4f. Checks for Windows terminal sessions (not enabled)

Terminal sessions on Windows (ConPTY) are in the code but **off in every
shipped build**: the constant `WINDOWS_SESSIONS_RELEASED` in
`modules/terminal/src/lib.rs` is `false` ([terminal.md](terminal.md),
"Windows: off until the physical Windows 11 checks"). They are verified
on the Windows CI runners only, in a debug test build with the test-only
`windows-terminal-sessions-tests` feature, where the agent runs inside
the test process and is not started by the app. **None of the checks
below has been performed yet**, and CI results alone never enable
sessions.

**Enabling** is one line, `WINDOWS_SESSIONS_RELEASED` from `false` to
`true`, in a pull request of its own that stays unmerged until every
check below has passed: the owner runs them on a **physical Windows 11
computer** (not a virtual machine or a CI runner) with the Windows
packages that the *Packaging* workflow built from that pull request's
commit (unsigned, like the release's), started from the app, so that the
agent runs as the app starts it (`DETACHED_PROCESS |
CREATE_NEW_PROCESS_GROUP`). Record the Windows build, the package and the
result of each check in the pull request; any failure keeps the switch
off. Until then, every release's Windows checks expect sessions to be
refused (as 4g check 9).

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | Windows 11 | Windows PowerShell, `cmd.exe` and `python.exe` in Allowed executables | Start each in Terminals; in PowerShell run `Start-Sleep 60`, in cmd `ping -t 127.0.0.1`, in Python `import time; time.sleep(60)`; press **Interrupt** in each | Each program stops what it runs at once (PowerShell and cmd show a new prompt, Python raises `KeyboardInterrupt`); the sessions keep running |
| 2 | Windows 11 | As check 1 | **Terminate** a session that runs `ping -t`; close the app's window and reopen Terminals | The session ends as terminated; no `ping.exe` is left in Task Manager; a running session survives the window and shows its output again |
| 3 | Windows 11 | A key *Run in terminal* with Program Windows PowerShell and Arguments `-NoExit`, `-Command` and `{{ projects.current.start_command }}`; PowerShell in both settings lists | Press the key | Refused before anything starts (`terminal-shell-interpolation`); the message says PowerShell reads its command line again on Windows |
| 4 | Windows 11 | A file `C:\tools\deploy.bat` in Allowed executables | Start `C:\tools\deploy.bat` and `C:\tools\deploy.bat.` in Terminals | Both refused (a batch file; a name ending in a dot); nothing starts |
| 5 | Windows 11 | A workflow with Interactive terminal running `cmd.exe /k echo hi` | Open the workflow editor; add an Interactive terminal from the palette; run it | The node can be placed and shows no warning; the run waits for the session and continues with its exit code |
| 6 | Windows 11 | A file `conpty.dll` (any DLL, renamed) in a folder on the user's `PATH` | Start a session | The session works; Process Explorer shows no `conpty.dll` from that folder loaded in `deckpilot-agent.exe` |
| 7 | Windows 11 | — | Look at Terminals, the Interactive terminal inspector and Settings › Modules › Terminal in English and Polish | Text fits; no "not supported on Windows" message remains |
| 8 | Windows 11 | Apps with their own icons installed (e.g. Visual Studio Code, a JetBrains IDE, Microsoft Office) | Pick each as an Open action's app; look at the app list and the key previews | Their icons show as with the release before (the agent's restricted DLL search, terminal.md "Windows: what the agent does at start", may hide an icon whose shell handler needs private DLLs: note any that is missing) |
| 9 | Windows 11 | A session running `ping -t 127.0.0.1` in cmd | Close the app's window, quit DeckPilot from the tray (the agent stops), start it again | The session ended with the agent; no `ping.exe` or `conhost.exe` of it is left in Task Manager |

## 4g. Checks for 0.20.0 (Run in terminal Program modes, Scripts 0.1.0)

0.20.0's three Program modes of Run in terminal (System program, Active
project resource, Fixed resource; the Working folder's modes; the *Runs
with* preview) are verified by automated tests and in CI only, with
fixture data: a real agent with a mock Stream Deck MK.2 and a stand-in
`bonprix` script. Scripts 0.1.0 (plugin API 1.14) is verified by automated
tests that run its released module in the real agent, not in an installed
build. **None of the checks below has been performed yet**; in particular
the owner's acceptance on real hardware (check 1) is **not yet done**.
Section 4f is kept for the Windows terminal session checks of #577, which
are not part of 0.20.0. Use the packages of the release-candidate commit
(the *Packaging* workflow's artifacts of that commit on `main`; unsigned
on Windows and Linux, like the release's) and a fresh test user or a
backup of the data folder. Allow only programs you would run yourself;
nothing here needs administrator rights.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | The owner's computer and environment, physical Stream Deck, the real `bonprix` (**owner's acceptance, not yet done**) | 0.20.0; *Allow keys to start terminal sessions* on; `bash` **not** in the allowed executables; a key *Run in terminal* with Program mode **System program**, Program `/usr/bin/bash` (`/bin/bash` on macOS) and Arguments `-lc` and `bonprix start fr --allow-local-cert` | Press the key; in the action editor choose *Allow…* and confirm; press the key again; type into the session | Before `bash` is allowed nothing starts and the editor says it is not allowed yet; *Allow…* asks first and adds exactly that file; then the key starts `bonprix start fr --allow-local-cert` through `bash -lc`, its output shows and it takes input; the Terminals page shows `-lc "bonprix start fr --allow-local-cert"` as two whole arguments; the audit names only the program |
| 2 | Any | Check 1's action | Pick `/usr/bin/bash` (or `/bin/bash`) from the searchable list of allowed executables, then by typing a path with a space and with *Browse…*; switch between the three Program modes and back | The list shows each allowed executable with its file, missing, denied and duplicate entries; the verdict under the field follows the program; switching modes never converts a value and switching back restores it |
| 3 | Any | Projects on; a project whose `www` repository folder has a space; check 1's action with Working folder `{{ projects.current.repositories.www.path }}`, then a folder path typed by hand, then a folder that does not exist | Press the key for each | The session starts in the repository's folder, then in the typed folder; the missing folder fails the run and is not created, and the home folder is not used |
| 4 | Any | Projects on; projects PLG, FRG and Shared with a `start_command` variable; `bash` allowed in Settings › Modules › Terminal (as after check 1); System program `bash` with Arguments `-lc` and `{{ projects.current.start_command }}`; *Shells that may receive values from variables* empty | Press the key; add `bash` to that setting (confirm the warning); with PLG, FRG and Shared active in turn, press the key | Without the opt-in the run is refused before anything starts and the message names the setting; with it each project runs its own start command as one argument |
| 5 | Any | A Run in terminal action with a sensitive variable and an unresolved variable in its Arguments | Open the action and look at *Runs with* | The program, each argument whole, the working folder and the permission are shown; the sensitive value is hidden; the unresolved variable is shown as an error, never as an argument |
| 6 | Any, upgrade | 0.19.1 with Run in terminal actions using **Fixed resource** and **Active project resource** | Install 0.20.0; open each action; press each key | The actions open in their mode with their values unchanged and run as before |
| 7 | Any, fresh install | New test user | Open Marketplace › Installed › Scripts; try to run anything of it; turn it on and review the permissions; give consent; on the Scripts page write a script that reads and writes a file in a folder granted on its Permissions tab and trust it; run it from a key with *Run script*; change it to write outside that folder, trust it again and run it | Scripts 0.1.0 is installed and **off**; nothing of it runs before consent; turning it on asks for its `scripts` permission (files, programs, shells) in the normal dialog; after consent the Scripts page appears; the script works inside its grant and is refused outside it |
| 8 | Any, upgrade | 0.19.1, configured with projects, variables, workflows and plugins | Install 0.20.0; open Marketplace › Installed; turn Scripts on and give consent, then turn it off; restart DeckPilot and the agent | No migration and no new backup; the same configuration; the nine bundled plugins at the versions of 0.19.1; Scripts 0.1.0 installed and off until consent; once turned off it stays off after the restart; app and agent at 0.20.0 |
| 9 | Windows 11 | 0.20.0; a key *Run in terminal* with System program `C:\Windows\System32\cmd.exe` | Press the key; open Settings › Modules › Terminal | Refused: terminal sessions are not available on Windows yet; the Terminal module is shown as unavailable; nothing starts |
| 10 | Any | A workflow with a Run in terminal step whose Working folder is a path typed by hand | Export the workflow to a file; import it on another test user | The file has no working folder path, program or arguments; the import lists the commands to set |
| 11 | macOS, signed in-app update | 0.19.1 from its release, configured | After 0.20.0 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.20.0; Scripts installed and off |
| 12 | Any | — | Look at the Program and Working folder modes, the list of allowed executables, the *Allow…* confirmation, *Runs with*, the Scripts consent dialog and the Scripts page in English and Polish | Text fits, no clipped buttons |

Record the OS version, package and result of each check in the release's
validation notes. Check 11 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## 4h. Checks for 0.21.0 (Workday confirmation window, gesture cards and editor, workflow canvas)

0.21.0's Workday confirmation window (schema 21, IPC protocol 27,
[gestures-and-work-session.md §14](gestures-and-work-session.md#14-workday-021-the-confirmation-window))
is verified by automated tests only: the agent's Workday scenarios run on
an injected clock with a simulated Stream Deck MK.2, and the upgrade from
schema 20 on a fixture written by 0.20's code. The compact gesture cards
and their action editor, and the workflow canvas on React Flow 13, are
verified by the app's automated tests only, as are the fixes for sensitive
workflow values reaching Run in terminal (check 14). **None of the checks
below has been performed yet**; checks 1 to 4 and 9 need a **physical
Stream Deck**.
Section 4f (Windows terminal sessions) still does not apply: sessions stay
off on Windows in 0.21.0. Use the packages of the release-candidate commit
(the *Packaging* workflow's artifacts of that commit on `main`; unsigned on
Windows and Linux, like the release's) and a fresh test user or a backup of
the data folder. No workflow used here needs to touch git, docker, Jira or
Tempo: a start and an end check that only wait, show a notification or ask
a question are enough.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | Any, physical Stream Deck | 0.21.0; a profile with a Work Session key; Work Session settings at their defaults (confirmation window 5 s, *Count time from* the key press, *End-of-day check* hold the key); an end check workflow that outputs `canFinish` true | Click the key to start; click it again while working; hold it to run the end check; watch the key; click it before the countdown ends | The session starts at the click; a click while working only shows what to do next and changes nothing; after the passed check the key shows *Confirm end* counting down 5…1 once a second; the click finishes the session at the moment of the press (the history shows that time); the key then shows the finished session's duration; a second click within 1 s of the finish starts nothing |
| 2 | Any, physical Stream Deck | Check 1's profile | Run the end check; let the countdown run out; click the key once after it ran out; hold the key again and click within the new countdown | When the window ends the key shows *Expired* and the session goes on with its timer running; the late click does not finish it; holding the key runs a fresh check and opens a fresh window, whose click finishes the session |
| 3 | Any, physical Stream Deck | Check 1's profile | Run the end check; during the countdown quit DeckPilot and the agent (or restart the agent in Settings › Background Agent); start them again; click the key; then also try with a sleep of the computer and with a change of the Work Session settings during the countdown | After the restart the window is closed: the click does not finish, the app says the confirmation was withdrawn, and the session and its time go on; the same after the sleep and after saving the settings; a fresh end check opens a fresh window |
| 4 | Any, physical Stream Deck | Check 1's profile with a start workflow that waits 10 s | With *Count time from* the key press, click the key and watch the elapsed time in the app and on the key; finish the session; set *Count time from* to the end of the start workflow and repeat | From the press: the time runs from the click, through the 10 s start; from the end of the start workflow: the time starts only once the start workflow ended (as in 0.20.0); the history of both sessions shows those starts |
| 5 | Any | A start workflow that fails, then one that asks a question; an end check that asks a question | Start a session with each; on the failure hold the key, then click it; for the questions answer them in Workflows › Pending tasks | A failed start keeps the session and its time (the key shows *Start failed* in red; the app shows *Needs attention* and names the failed actions); holding the key retries the start without touching the time, a click acknowledges; a question makes the key say *Answer in app* and the result applies once answered |
| 6 | Any | Check 1's profile | Set *End-of-day check* to *Double-click the key* (with the key's double click set to the Work Session in the Layout Designer); set the confirmation window to 1, 61 and 30 s | The double click runs the end check and the hold no longer does; 1 and 61 are refused with the allowed range (2–60 s) and Save stays off; 30 s is saved and the next countdown starts at 30 |
| 7 | Any, upgrade | 0.20.0 with a Work Session profile, finished sessions and one session **working** | Install 0.21.0; open the Work Session settings and history; finish the working session through the confirmation window; quit, install 0.20.0 again and start it; restore `backups/deckpilot-schema20-*.db` | An encrypted backup `deckpilot-schema20-*.db` is made before the migration; the settings show the defaults (5 s, from the key press, hold the key); finished sessions keep their times and the working one keeps its start; it finishes in the window; 0.20.0 refuses the upgraded database and changes nothing; with the backup restored 0.20.0 opens it as before |
| 8 | Any | A profile with keys using a single click, a double click, a long press and an empty gesture, one with parameter overrides, one with its own label and one whose plugin is missing | Look at the gesture cards; hover or focus each status mark; click a card; double-click a card, press Enter and Space on a focused card, tap the pencil; drag an action from the Action Library over a card; use *Add action* on an empty card | Every card has the same size and shows the gesture, the action, its type and one row of status marks, each with its full meaning in a tooltip and to a screen reader; a click only focuses; the double click, Enter, Space and the pencil open the gesture's action editor in place of the device preview; nothing on a card runs an action; nothing opens during a drag; *Add action* moves the focus to the Action Library's search |
| 9 | Any, physical Stream Deck | Check 8's profile | In a gesture's editor change the label and a parameter override, Save; open the double click's and the long press's editors, change the double-click window and the long-press time, Save; type an invalid time (`1e`, `0`); change a value and try to switch the gesture, go Back, press Escape, change the profile and quit; press the keys on the Stream Deck | Save applies only what changed and keeps the values; the times are in the double click's and long press's editors and are saved with the key; an invalid time is explained and the editor's Save stays off; the editing bar's Save and Cmd+S save nothing and show why; every way of leaving asks before unsaved values are dropped; the keys on the device use the new label, parameters and times; why a gesture may not run (missing plugin) is explained in its editor |
| 10 | Any | Workflows with several steps, a decision and connections | With the operating system in light appearance, open the workflow builder; drag and connect steps; select a connection; delete a step and a connection; zoom, pan and fit the view; save, close and reopen | As in 0.20.0, a selected connection stays under the step cards and fit view leaves a small margin around the steps; the canvas is dark like the rest of the app (in 0.20.0 it turned light with a light system appearance); changes are saved and reopen unchanged |
| 11 | Windows 11 | 0.21.0; a key *Run in terminal* with System program `C:\Windows\System32\cmd.exe` | Press the key; open Settings › Modules › Terminal | Refused as in 0.20.0 (4g check 9): terminal sessions are not available on Windows yet; the Terminal module is shown as unavailable; nothing starts |
| 12 | macOS, signed in-app update | 0.20.0 from its release, configured with a Work Session profile | After 0.21.0 is published: Check for updates, install | No keychain prompt; the backup `deckpilot-schema20-*.db` is made; same configuration; app and agent at 0.21.0; the ten bundled plugins at the versions of 0.20.0, Scripts still as it was (off unless consented) |
| 13 | Any | — | Look at the Work Session key faces (*Confirm end*, *Expired*, *Start failed*, *Check again*, *Answer in app*, the finished duration), the Work Session settings and status, the gesture cards' marks and tooltips and the gesture editor in English and Polish | Text fits on the key and in the app, no clipped buttons |
| 14 | macOS or Linux | Terminal sessions allowed; `bash` allowed; a workflow with a question whose answer is marked **sensitive**, followed by a Run in terminal step with System program `bash` whose Arguments are mapped (Template) to `{{ steps.<question>.output.answer }}`; a second workflow whose step has its own Arguments `-lc` and `{{ steps.<question>.output.answer }}`; a third with the answer mapped into the Title | Run each workflow and type an answer | Each Run in terminal step fails with `terminal-sensitive-value` before anything starts; no terminal session appears; the answer appears neither in the run's report nor on the Terminals page nor in the agent's log (also at debug level) |

Record the OS version, package and result of each check in the release's
validation notes. Check 12 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## 4i. Checks for 0.22.0 (key effects, Run in terminal wait mode, trigger context)

0.22.0's key effects ([key-effects.md](key-effects.md): the engine, the
Pulse, Flash and Solid overlays, Set and Clear Key Effect, Run in
terminal's key feedback, effect profiles with their previews and the
device mirror; schema 22, IPC protocol 28, export payload 10, plugin API
1.15), Run in terminal's wait mode
([terminal.md](terminal.md#execution-result-and-wait-mode)) and the
workflow trigger context
([variables.md §2.10](variables.md#210-trigger-context)) are verified by
automated tests only: the agent's tests drive a simulated Stream Deck
MK.2, and the upgrade from schema 21 runs on a schema 21 store.

**Physical validation on a Stream Deck MK.2 is pending
([#650](https://github.com/knittingcode/deckpilot/issues/650)) and is not
claimed for this release.** How the effects look and time on a real
device (colours, brightness, the 100 ms frame step, the flash counts, the
key restored afterwards) has not been seen on hardware. **None of the
checks below has been performed yet**; checks 1 to 5 need a **physical
Stream Deck**. Section 4f (Windows terminal sessions) still does not
apply: sessions stay off on Windows in 0.22.0. Use the packages of the
release-candidate commit (the *Packaging* workflow's artifacts of that
commit on `main`; unsigned on Windows and Linux, like the release's) and
a fresh test user or a backup of the data folder.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | macOS or Linux, physical Stream Deck MK.2 | 0.22.0; a key *Run in terminal* with System program `bash`, Arguments `-lc` and `sleep 5; exit 0`, *Key appearance during execution* ticked with *Terminal status* | Press the key; watch it until the program ends; change the command to `exit 3` and press again; press again and choose *Stop* in Terminals while it runs | While the program runs the key pulses yellow; after exit 0 it flashes green 5 times, after exit 3 red 5 times, after *Stop* grey twice; then the key looks exactly as before (image, title, state); no other key changes; the key's configuration is unchanged |
| 2 | Any, physical Stream Deck MK.2 | A workflow started by a key: *Set Key Effect* (running, the trigger key), a 5 s wait, a Condition, then *Set Key Effect* succeeded or failed; a second workflow with *Set Key Effect* on another key of the page by its id, persistent, then *Clear Key Effect* | Press the keys; cancel the first workflow during its wait; run the first workflow from the app (no key) | The effects appear on the right keys and end with the run or their time; cancelling ends the running effect; *Clear Key Effect* removes the persistent one; started from the app, the step fails with `no-trigger-key` and no key changes |
| 3 | Any, physical Stream Deck MK.2 | Settings › Key effects: duplicate *Terminal status*, change colours, speed, flash count, thickness and corner radius; use it in check 1's action | Compare each state's preview with the device; turn on reduced motion in the operating system | The device shows what the preview shows, at the same timing; the built-in profile cannot be edited; a profile in use cannot be deleted and the page lists where it is used; with reduced motion the preview shows one still frame |
| 4 | Any, physical Stream Deck MK.2 | Check 1's profile; the Layout Designer open on the key's page | Press the key while watching the editor's device mirror | The mirror shows the same effect over the same key, in step with the device; switching page or layout in the editor shows that page's effects only |
| 5 | Any, physical Stream Deck MK.2 | A workflow that reads `{{ workflow.trigger.key.id }}`, `….key.index`, `….gesture`, `….device.model` and `….page.id` into a notification | Press its key with a click and a long press; change the page during a run that waits 5 s; run it from the app | The values name the pressed key, gesture and device; a page change during the run does not change them; from the app the key fields have no value and a step that needs one fails before it does anything |
| 6 | macOS or Linux | A workflow: *Run in terminal* with Completion *wait* (`exit 0`, then `exit 2`, then a program that does not exist), then a Condition on its `status` and `exitCode` | Run it three times; stop one run while it waits | The workflow waits without blocking DeckPilot; exit 0 continues with `status` `succeeded`, exit 2 takes the error path with `failed` and `exitCode` 2, the missing program `launchFailed` with its error code and no exit code; cancelling the run stops the session |
| 7 | Any, upgrade | 0.21.0 with a configuration (profiles, workflows, a Work Session profile) | Install 0.22.0; create a key effect profile; quit, install 0.21.0 again and start it; restore `backups/deckpilot-schema21-*.db` | An encrypted backup `deckpilot-schema21-*.db` is made before the migration; everything opens as before; 0.21.0 refuses the upgraded database and changes nothing; with the backup restored 0.21.0 opens it as before (without the new profile) |
| 8 | Any | 0.22.0 with a custom key effect profile used by an action | Export everything; import the file into 0.21.0; export a configuration without key effects and import it into 0.21.0 | The export with profiles is payload 10 and 0.21.0 refuses it ("the export uses format version 10") without importing anything; the export without profiles imports into 0.21.0 |
| 9 | Any | A test plugin with `keyEffects` scope `trigger` and `engines.pluginApi` `^1.15`, sideloaded | Install it in 0.22.0 and consent; run its action from a key; install it in 0.21.0 | 0.22.0 asks for the low-tier consent and the effect shows on the pressed key only, ending with the run; 0.21.0 does not install it |
| 10 | macOS, signed in-app update | 0.21.0 from its release, configured | After 0.22.0 is published: Check for updates, install | No keychain prompt; the backup `deckpilot-schema21-*.db` is made; same configuration; app and agent at 0.22.0; the ten bundled plugins at the versions of 0.21.0, Scripts still as it was; no Key Effects plugin is installed or offered |
| 11 | Any | — | Look at Settings › Key effects, Run in terminal's *Completion* and *Key appearance during execution*, Set and Clear Key Effect and the plugin consent texts of the three `keyEffects` scopes in English and Polish | Text fits, no clipped buttons |
| 12 | Windows 11 | 0.22.0; a key *Run in terminal* with System program `C:\Windows\System32\cmd.exe` | Press the key | Refused as in 0.21.0 (4h check 11): terminal sessions are not available on Windows yet; nothing starts |

Record the OS version, package and result of each check in the release's
validation notes. Check 10 can only run after publication; every other
check can run on the release-candidate packages before the tag. Checks 1
to 5 are the physical validation of #650; until they are recorded there,
0.22.0's key effects count as verified on simulated devices only.

## 4j. Checks for 0.22.1 (Key Effects plugin bundled, Marketplace retry, menu bar menu)

0.22.1 bundles the Key Effects plugin 0.1.0 (`deckpilot.key-effects`,
plugin API 1.15, class `default`, its signed release; package sha256
`a9e27ce1df475afc4310d225ff96f45ffc4c9bdba4e17dd1bf30960dc7c205e7`),
retries a failed registry request for a plugin's details once, and
rebuilds the menu bar menu only when it changes. No migration, IPC
protocol 28, schema 22, export payload 10, plugin API 1.15, all as in
0.22.0. These are verified by automated tests only:
`apps/agent/tests/plugins_key_effects_released.rs` runs the released
0.1.0 as the release bundles it on a simulated MK.2.

**Physical validation on a Stream Deck MK.2 is still pending
([#650](https://github.com/knittingcode/deckpilot/issues/650)) and is not
claimed for this release**; section 4i's checks 1 to 5 still apply.
**None of the checks below has been performed yet**; check 2 needs a
**physical Stream Deck**. Section 4f (Windows terminal sessions) still
does not apply. Use the packages of the release-candidate commit (the
*Packaging* workflow's artifacts of that commit on `main`; unsigned on
Windows and Linux, like the release's) and a fresh test user or a backup
of the data folder.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | Any, fresh install | 0.22.1 on a new user | Open Settings › Plugins | *Key Effects* 0.1.0 is installed and **turned off**; turning it on asks for consent to its `keyEffects` permission (scope `layout`, medium tier); declining leaves it off and grants nothing |
| 2 | Any, physical Stream Deck MK.2 | Check 1 with consent given; a workflow started by a key with the plugin's *Show run status* (or *Set key effect*) on the trigger key, a 5 s wait, then *Clear key effect* | Press the key | The effect shows on the pressed key (or a key of its layout) only and ends with the run or *Clear key effect*; the key looks as before afterwards |
| 3 | Any, upgrade | 0.22.0, configured | Install 0.22.1; open Settings › Plugins; remove Key Effects; quit and start DeckPilot again | No migration and no new backup; the same configuration; the ten other bundled plugins unchanged; Key Effects 0.1.0 seeded turned off; once removed it stays removed after the restart |
| 4 | Any | 0.22.1, the Marketplace open | Make the registry answer one plugin's details with a server error once (or drop the connection briefly) and refresh | The plugin stays listed (the request is retried once); a detail that fails verification is still refused |
| 5 | macOS | 0.22.1 | Click the menu bar icon repeatedly while the agent starts and during a run | The menu opens every time |
| 6 | macOS, signed in-app update | 0.22.0 from its release, configured | After 0.22.1 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.22.1; Key Effects installed and turned off |
| 7 | Any | — | Look at the Key Effects plugin's actions and its consent text in English and Polish | Text fits, no clipped buttons |
| 8 | Windows 11 | 0.22.1; a key *Run in terminal* with System program `C:\Windows\System32\cmd.exe` | Press the key | Refused as in 0.22.0 (4i check 12): terminal sessions are not available on Windows yet; nothing starts |

Record the OS version, package and result of each check in the release's
validation notes. Check 6 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## 4k. Checks for 0.22.2 (security rebuilds of the bundled plugins, workflow, terminal, Scripts, Key Effects)

0.22.2 bundles the security rebuilds of the eleven official plugins
(Docker 0.1.2, Git 0.1.2, GitHub 0.2.2, GitLab 0.1.3, Jira 0.1.3, Key
Effects 0.1.1, Notifications 0.1.3, Projects 0.3.1, Scripts 0.1.1,
Workflows 0.1.2, Workspace 0.1.2; `plugins/first-party/artifacts.json`),
moves the plugin runtime to Wasmtime 50.0.5 and the app, the agent and
the plugin runtime to serde_json 1.0.157 and serde 1.0.230, and fixes workflow node threads, terminal process
groups, stopped programs on macOS, Scripts steps in workflows and late key
effects (CHANGELOG). No migration, IPC protocol 28, schema 22, export
payload 10, plugin API 1.15, all as in 0.22.1. The fixes are covered by
automated tests; the checks below are the manual ones.

**Physical validation on a Stream Deck MK.2 is still pending
([#650](https://github.com/knittingcode/deckpilot/issues/650)) and is not
claimed for this release**; section 4i's checks 1 to 5 still apply.
**None of the checks below has been performed yet**; check 6 needs a
**physical Stream Deck**. Section 4f (Windows terminal sessions) still
does not apply. Use the packages of the release-candidate commit (the
*Packaging* workflow's artifacts of that commit on `main`; unsigned on
Windows and Linux, like the release's) and a fresh test user or a backup
of the data folder.

| # | Platform | Setup | Steps | Expected |
| - | -------- | ----- | ----- | -------- |
| 1 | Any, upgrade | 0.22.1, configured; GitHub and Scripts turned on with their grants, Docker turned off | Install 0.22.2; open Settings › Plugins | No migration and no new backup; the eleven bundled plugins at the versions above; GitHub and Scripts still on with the same grants, Docker still off; nothing new is asked for |
| 2 | Any, fresh install | 0.22.2 on a new user | Open Settings › Plugins | The eleven bundled plugins at the versions above, the default ones seeded as in 0.22.1 (Key Effects and Scripts turned off until consent) |
| 3 | Any | 0.22.2, a workflow with two Sub-workflow nodes in parallel branches, each running four parallel *Delay* steps | Run it and watch the run | Never more than four steps shown running at once; the run ends |
| 4 | macOS, Linux | 0.22.2; a key *Run in terminal* running `sh -c 'nohup sleep 600 >/dev/null 2>&1 </dev/null & sleep 1'` | Press the key, wait for the session to end; look for `sleep 600` (`pgrep -f "sleep 600"`) | No `sleep 600` left running |
| 5 | Any | 0.22.2; a project A and a project B; a workflow with a Scripts step that lists the project's repositories after a 10 s *Delay* | Start it with A active, switch to B during the delay | The Scripts step lists A's repositories |
| 6 | Any, physical Stream Deck MK.2 | 0.22.2, Key Effects on; a key whose workflow ends with a five-flash result | Press the key while the machine is busy (a build running) | Five flashes on the device, and the app's mirror shows the key's pulse again after the flash |
| 7 | macOS | 0.22.2; *Use smart quotes and dashes* on | Type `echo "x"` into *Run in terminal* › Arguments, save, reopen | The quotes stay straight |
| 8 | Any | 0.22.2 in Polish | Open Settings, the Action Library and the Variables page | Built-in modules and their actions in Polish; `workflow.state` and `workflow.revision` named *Run state* and *Workflow revision*, not *Run id* |
| 9 | Any | 0.22.2, no network at start | Start DeckPilot, open the Marketplace, connect the network | The Marketplace says the registry cannot be reached and when it tries again, then shows the verified registry (seq 5 or later) without Retry |
| 10 | macOS, signed in-app update | 0.22.1 from its release, configured | After 0.22.2 is published: Check for updates, install | No keychain prompt; same configuration; app and agent at 0.22.2; plugins as in check 1 |
| 11 | Windows 11 | 0.22.2; a key *Run in terminal* with System program `C:\Windows\System32\cmd.exe` | Press the key | Refused as in 0.22.1: terminal sessions are not available on Windows yet; nothing starts |

Record the OS version, package and result of each check in the release's
validation notes. Check 10 can only run after publication; every other
check can run on the release-candidate packages before the tag.

## Results for 0.5.0

| Area | Result | How |
| ---- | ------ | --- |
| macOS signing | Verified | Test releases `v0.5.0-1` and `v0.5.0-2` (CI): app and agent Developer ID signed, hardened runtime, no entitlements, agent identifier `io.github.knittingcode.deckpilot.agent`, strict verification — for the app on disk, in the updater archive and in the disk image, on Apple silicon and Intel |
| Notarization | Verified | Apple accepted the app and the disk image for both architectures (both test releases); tickets stapled; Gatekeeper accepts the disk image downloaded from the draft with a quarantine attribute (`source=Notarized Developer ID`) |
| Release pipeline | Verified | `v0.5.0-2`: all four platform builds, every manifest entry verified against the updater key including the signed version, `SHA256SUMS` checked, a **draft pre-release**, nothing published. `v0.5.0-1` found two blockers (Windows OpenSSL/Perl, RPM and pre-release versions), both fixed |
| Update between versions | Verified locally | `update-test.sh` 0.5.0 → 0.5.1: tampered update rejected, the installed version and agent kept running; signed update installed, app and agent restarted at 0.5.1, same encrypted configuration (3 profiles, active profile and project). Found and fixed: the app did not follow an agent unlocked elsewhere |
| Keychain after an update | Unverified | Needs two consecutive Developer ID signed releases (section 2) |
| Stream Deck MK.2 | Not tested | No device was connected; checklist in section 3 |
| Windows, Linux | Installers built and verified in CI | Manual checks in section 4 not performed |

## 5. Release security audit

| Topic | Status | Evidence |
| ----- | ------ | -------- |
| Updater signatures | Verified | Every artifact is minisign-signed; the app verifies with the compiled-in key before installing; `verify-release` checks every manifest entry in CI (test release `v0.5.0-2`) |
| Signed version (downgrade by replay) | Verified | `requireSignedVersion`: the signature's signed comment must name the announced version; checked in `verify-release`; the Tauri CLI writes it (checked on real builds) |
| Version comparison, downgrades | By design | The updater installs only newer versions (`allowDowngrades` is off); the stable channel offers no pre-releases (`releases/latest`) |
| Manifest validation | Verified | Download URLs must be DeckPilot release downloads; manifest version must equal the sources' |
| Download integrity | Verified | Signature over the downloaded artifact (a tampered artifact is rejected: update test); HTTPS from GitHub; `SHA256SUMS` and build provenance attestations on releases |
| App/agent compatibility | By design, tested | Same version required: the app detects a mismatching agent and offers to restart it with the bundled one; the update stops the agent before replacing files and starts the new one (update test) |
| SQLCipher migrations | Tested | A newer schema is refused; upgrades run after a verified encrypted backup, in one transaction (storage tests) |
| Failed updates | Tested | A rejected or failed update leaves the installed version and its agent running (update test); the downloaded update stays ready to retry |
| Interrupted and stalled downloads | Tested | Connection closed early, stalled (60 s read timeout), server errors: the download fails, nothing partial is kept, the next attempt starts over; a stalled check or download no longer blocks the updater (desktop `updates_tests.rs`, loopback server, throwaway keys) |
| Failure diagnostics | Tested | Each failure says what happened, the state of the installation and what to do; it is shown and appended to `updates.log` in the log directory (no key material) |
| Release artifact integrity | Verified | Draft-only releases; checksums verified in the release workflow; attestations (`gh attestation verify`) |
| Certificate expiry | Checked | The signing check fails on an expired Developer ID certificate and warns 60 days ahead. Shipped apps keep working after expiry: signatures carry a secure timestamp and the notarization ticket is stapled |
| Updater key | Not rotated | The minisign key has no expiry; losing it means installations cannot verify updates (keep the offline backup, see [releasing.md](releasing.md)) |

