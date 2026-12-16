# Roadmap

Milestones are deliberately small. Each one ends with working, tested
functionality.

## Milestone 0 – Foundation (done)

- Cargo and pnpm workspaces, CI on Linux, macOS and Windows
- Domain model: actions, workflows, profiles, projects, resources, devices,
  layouts
- Execution engine and hardware-independent runtime
- SQLite storage with migrations; optional SQLCipher build
- Configuration app: dashboard, actions, profiles, projects, devices, settings

## Milestone 1 – Background agent and MK.2 support (done; Windows and Linux hardware tests pending)

Implemented:

- `deckpilot-agent` binary that runs independently of the configuration app,
  with a system tray on Linux, macOS and Windows
- HID driver for the Stream Deck MK.2 (discovery, reconnection, key input, key
  images, brightness)
- Authenticated, versioned local IPC; configuration reload; event subscription
- Profile and project switching without restarting the agent
- Key image rendering from labels; generated default layouts
- Per-user start at login

- The agent bundled with the configuration app's release builds
- The MK.2 driver tested on a physical device on macOS
  ([mvp-acceptance.md](mvp-acceptance.md#physical-mk2-2026-11-13))

Remaining before the milestone is complete:

- Test the MK.2 driver on a physical device on Windows and Linux, and with
  more than one device at a time

## Milestone 1.x – Polish

- Icons on keys (done: custom icons and an icon library in 0.6.0)
- Event-driven device discovery where the OS provides hotplug notifications

## Milestone 2 – Configuration studio, live development, updates (done in 0.6.0)

Implemented:

- Action Library, Workflow editor (conditions, overrides, reordering), profile
  and project management, per-machine resource mappings
- Device model catalog (MK.2, XL, Stream Deck +; the XL and Stream Deck +
  are layout design only, with no driver) and a visual layout designer that
  works without hardware
- Supervised live development environment (`make up`, `pnpm dev`) with
  simulated devices and isolated data
- Signed updates from GitHub Releases with coordinated agent restart, and a
  release pipeline that builds, signs and checks draft releases and
  publishes them from a protected release tag
  ([releasing.md](releasing.md))
- The updater signing key provisioned; signed updates and Keychain
  continuity verified between two Developer ID signed builds
  ([updates.md](updates.md))
- Modular feature architecture: built-in modules (`general`, `projects`) with
  namespaced action types, module-driven navigation, enable/disable without
  losing configuration; projects stored per profile with database constraints
- An empty Action Library on new installations; demonstration data only in
  the development seed

Remaining before the milestone is complete:

- Verify an update between two published releases end to end
  ([updates.md](updates.md#verification-status))

## Milestone 3 – Security and portability (v0.4; done on macOS)

Implemented:

- An always SQLCipher-encrypted database; by default with a random key in
  the OS credential store (opens at login without a password), optionally
  password-protected (Argon2id); explicit switching in both directions,
  password change, lock, automatic locking (sleep, inactivity), Touch ID on
  macOS, and a fresh authentication for sensitive operations
- Safe encryption of databases from earlier versions, keeping the original
  until the user removes it
- Verified encrypted backups before schema upgrades, migration history and
  a compatibility policy between versions
- Encrypted configuration export and import with preview, merge/replace,
  conflict resolution and resource mapping
- Module portability contracts and module-owned schema versions
- A signing check for the updater keys and build provenance for releases
- macOS code signing: Developer ID signed, hardened runtime, notarized and
  stapled builds (verified on the `v0.6.0-alpha.2` draft), which keeps
  macOS from asking for Keychain access after updates
- Credentials for modules (HTTP, GitHub, GitLab, Jira) stored on this
  computer and used by name, never exported

Remaining before the milestone is complete:

- An end-to-end update between two published releases
- Windows code signing (Authenticode); Windows and Linux builds are not
  code-signed yet
- Windows Hello and polkit as system authentication; locking with the
  screen lock on Windows

## Milestone 4 – Platform actions (done in 0.6.0)

- Platform services behind explicit interfaces: the System module (open
  applications, web pages, files and folders, run commands), the Workspace
  module (editors, repositories, pages) and the Git and HTTP modules
- Docker/Compose environment actions (the Docker module)
- Actions declare what running them does, and actions that change things
  say so before they are saved; commands and Compose changes are off until
  allowed on each computer

## Milestone 5 – Release builds and update distribution (done in 0.6.0)

- Release builds for macOS, Windows and Linux, a signed update manifest per
  channel, `SHA256SUMS`, a signing record and build provenance, assembled
  into a draft release and checked before publication
  ([releasing.md](releasing.md))
- Stable and pre-release update channels
- The first pre-release (`v0.6.0-alpha.3`) and the first stable release
  (`v0.6.0`) published by that pipeline

## Keys, variables and work sessions (done in 0.6.0)

- Key gestures (click, double click, long press), stateful keys and the
  Work Session ([gestures-and-work-session.md](gestures-and-work-session.md))
- Shared variables and one variable registry for core, module and workflow
  values, with a variable picker ([variables.md](variables.md))
- Workflow triggers, sub-workflows with inputs and outputs, and workflow
  variables; GitHub, GitLab and Jira modules (read-only)

## Plugin Marketplace (done in 0.7.0)

- Sandboxed WebAssembly plugins in a separate plugin host behind a
  permission broker, on by default, installed from DeckPilot's signed
  Marketplace (checked against root keys built into DeckPilot), with
  consent, updates, rollback and uninstall
  ([docs/marketplace](marketplace/agent-integration.md))
- The GitHub, GitLab and Jira integrations and notifications run as
  bundled first-party plugins

## Developer features as plugins (done in 0.10.0)

- Git, Docker, Workspace, GitHub, GitLab, Jira and Projects come only from
  their bundled first-party plugins, and workflow management from
  `deckpilot.workflows`; the built-in modules are removed (WP-C5, WP-C6 of
  [marketplace/module-migration.md](marketplace/module-migration.md)).
  Stored keys keep their ids and are unavailable with the reason until the
  plugin serves; the core runs without any optional plugin

## System monitor keys (done in 0.8.0)

- CPU, memory, network and disk keys in the System module (`system.cpu`,
  `system.memory`, `system.network`, `system.disk`): read-only actions
  whose keys show the value live with warning and critical thresholds,
  from one shared sampler that reads only while such a key is shown
  ([integration-modules.md](integration-modules.md#system-system))

## Later releases

Everything released after these milestones (among them the Projects,
Scripts and Key Effects plugins, terminal sessions on macOS and Linux,
and key effects) is described per release in [CHANGELOG.md](../CHANGELOG.md)
and the [release notes](https://github.com/knittingcode/deckpilot/releases).

## Later

- Drivers for more Stream Deck models (XL, Stream Deck +, encoders and
  touch surfaces), after hardware testing; today only the MK.2 has a
  driver
- Hardware testing on Windows and Linux
- Terminal sessions on Windows: in the code but off in every release until
  they have been checked on a physical Windows 11 computer
  ([terminal.md](terminal.md))
- Git Providers and Calls: held, not part of any release

## Out of scope

- Cloud synchronization, telemetry or analytics
