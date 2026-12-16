# Releasing

Releases are built by `.github/workflows/release.yml` when a release tag
is pushed (or when the workflow is started manually for an existing tag),
in two stages: stage A builds, signs and checks everything into a **draft**
release; stage B publishes it automatically once every check has passed
again ([release steps](#release-steps)). Creating the protected release tag
is the authorization: the `production-release` environment has no required
reviewers, and only the repository administrator role can create `v*` tags
([release authorization](#release-authorization)). There is no approval
step in the run.

## Release tags and the tag gate

Only these tags build a release; the trigger's `v*` is just a preliminary
filter:

| Tag | Example | Kind | GitHub release |
| --- | ------- | ---- | -------------- |
| `vX.Y.Z` | `v0.6.0` | stable | release |
| `vX.Y.Z-alpha.N` | `v0.6.0-alpha.1` | pre-release | pre-release |
| `vX.Y.Z-beta.N` | `v0.6.0-beta.2` | pre-release | pre-release |
| `vX.Y.Z-rc.N` | `v0.6.0-rc.1` | pre-release | pre-release |

Exactly the expression
`^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-(alpha|beta|rc)\.[1-9][0-9]*)?$`:
no leading zeros, `N` from 1, no build metadata, nothing normalized.
`testv0.6.0`, `v0.6.0-bettta.1`, `v0.6`, `v01.0.0`, `v1.0.0-beta.0`,
`v1.0.0-preview.1` and `v1.0.0-extra` are all refused.

The first job of the workflow, **Validate the release tag** (`validate-tag`,
`tools/release-pipeline/validate-tag.sh`), is the authoritative gate. With
read-only permissions (`contents: read`, `checks: read`) it checks, without
changing anything:

1. the tag against the expression above;
2. the commit the tag points to (annotated tags are dereferenced with
   `git rev-parse "$TAG^{commit}"`) is the checked-out, unmodified commit
   and is reachable from the protected `main` branch: a tag on a side
   branch or on an unmerged commit is refused;
3. every version declaration matches the tag:
   `deckpilot-dev check-versions --tag <tag>` (the workspace version in
   `Cargo.toml`, which the agent and every crate inherit, the workspace
   packages in `Cargo.lock`, `apps/desktop/package.json`,
   `apps/desktop/src-tauri/tauri.conf.json` — the version the updater
   artifacts are signed for — and a `CHANGELOG.md` section);
4. the required checks passed on **exactly** that SHA, using the checks API:
   for every required check name, the latest check run of that commit
   (highest ID) must have concluded `success`; a missing, running,
   cancelled, skipped or failed check refuses the tag, and runs of other
   commits never count. The required checks are the pinned list in
   `tools/release-pipeline/required-checks.txt` — `Frontend`, `Storage with
   SQLCipher`, `Rust (ubuntu-latest)`, `Rust (macos-latest)`,
   `Rust (windows-latest)`, `Updater signing keys match` and
   `Dependency licenses` (the *CI* workflow's `cargo deny check licenses`
   of both Rust lock files, which runs on every pull request and every
   push to `main`) and `Plugins in the agent (ubuntu-latest)`,
   `(macos-latest)` and `(windows-latest)` (*Plugins in the agent*,
   `plugins-agent.yml`: every push to `main` runs it and reports these
   three names; a commit that changes no path of its `PATHS` list
   concludes `success` after its "Changed paths" step. A release commit
   bumps the version in `Cargo.toml` and `Cargo.lock`, both on the list,
   so it always runs the full plugin tests; for extra assurance, run the
   workflow by hand on the release commit (Actions → Plugins in the agent
   → Run workflow), which always runs everything), the required status
   checks of the *Protect main*
   ruleset — plus whatever the branch rules of `main` require when the
   release runs (read with `GET /repos/{owner}/{repo}/rules/branches/main`;
   if that cannot be read, the pinned list alone applies, with a warning).
   The *Signing check* workflow also runs on every push to `main` so that
   `Updater signing keys match` exists for the squash-merge commit that is
   tagged;
5. classification: `alpha`, `beta` and `rc` are pre-releases, a plain
   version is stable (`deckpilot-dev release-tag <tag>` must agree).

Its outputs `version`, `channel` (`stable` or `prerelease`), `sha`,
`prerelease` (`true`/`false`) and `msi_version` drive the rest of the
workflow. `msi_version` exists because Windows Installer accepts only
numeric versions (`0.6.0-alpha.1` fails the MSI build): alpha.N becomes
`X.Y.Z.N`, beta.N `X.Y.Z.(20000+N)`, rc.N `X.Y.Z.(40000+N)`, a stable
release `X.Y.Z`. Windows Installer compares only the first three fields
and DeckPilot's installer allows same-version upgrades, so the stable
release installs over its pre-releases. A version an MSI cannot carry
(major or minor above 255, patch above 65535, N above 19999) is refused by
the gate. Every later job builds `sha`, not whatever the tag points to by
then. Every other
job depends on `validate-tag` through `needs` (directly or transitively);
`tools/release-pipeline/check-workflow-gate.py` fails the *Release pipeline
tests* workflow if a job is added without it, if the gate gets write
permissions or if the workflow-level permissions grant write access. Only
the jobs that write to the draft release (draft, build, manifest, verify)
and the publishing job (publish, in the `production-release` environment,
behind the publication gate) have `contents: write`.

The gate refuses a tag pushed before main's CI on its commit has
finished (v0.20.0 was refused that way). It is never relaxed for that;
instead the tag is created only after the **pre-tag check**
(`tools/release-pipeline/pre-tag.sh`, [release steps](#release-steps))
has run this very gate on the commit, before the tag exists.

The tests (`tools/release-pipeline/test.sh`, run by
`.github/workflows/release-tests.yml` on pull requests that touch the
pipeline; not a required check) use a synthetic repository and mocked API
answers (`tools/release-pipeline/gh-stub.sh`); no real tag is created.
They cover the pre-tag check as well, against a local bare repository as
`origin`.

### The pre-tag check

```sh
tools/release-pipeline/pre-tag.sh <version> <sha> [--wait <minutes>] [--push [--sign]]
```

Run from a checkout of the repository, with `gh` logged in as the release
identity (the repository is taken from `origin`'s URL, or `REPOSITORY`). Read only, unless `--push` is given. It refuses, with
a message naming what is wrong, unless:

1. `v<version>` is a release tag (the gate's expression; a leading `v` in
   `<version>` is accepted);
2. `<sha>` is on `origin/main` (fetched first);
3. the tag exists neither locally nor on `origin`;
4. for a stable version, `CHANGELOG.md` at `<sha>` has the dated section
   `## [X.Y.Z] - YYYY-MM-DD` that `prepare-release` writes (a pre-release
   uses its `X.Y.Z` section, which may still say `Unreleased`);
5. `production-release` is set up as the release needs it to read the
   signing secrets: `check-environment.sh --maintainer`, the check of the
   *Protected release environment* job, except that the release identity's
   own token may bypass the tag ruleset (it must, to create the tag; the
   workflow checks its own token on every run). No secret is read;
6. **the release gate passes**: `<sha>`'s own
   `tools/release-pipeline/validate-tag.sh` — the script the release
   workflow will run, with `deckpilot-dev` built from `<sha>` as well — in a
   throwaway clone that holds the tag locally, so nothing is created here. That is the same version check (every version
   file at `<sha>` and a non-empty `CHANGELOG.md` section), MSI version,
   and the same required checks (`required-checks.txt` of `<sha>` plus the
   *Protect main* rules), each of which must have **completed with
   success on exactly `<sha>`**: queued, running, not yet reported,
   cancelled, skipped or failed all refuse. There is no second list of
   checks to maintain.

`--wait <minutes>` polls (every 30 seconds) while the only problem is
required checks that are queued, running or not yet reported, up to the
given time; a check that concluded with anything but success refuses at
once. `--push` then creates the annotated tag (`git tag -a`, message
`DeckPilot <version>`; `--sign` for `git tag -s`) on `<sha>` and pushes it
to `origin`, which starts the release workflow. Without `--push` it prints
the `git tag`/`git push` commands instead. The workflow still runs the
gate itself; the pre-tag check only makes sure it will pass.

### The former `vX.Y.Z-N` test tags

`v0.5.0-1` and `v0.5.0-2` were signed draft test builds. Tags of that form
**no longer start a release**: the gate refuses them. The tag `v0.5.0-1`,
the tag `v0.6.0-alpha.1` and the draft releases of 0.5.0-1 and 0.5.0-2 have
been deleted; the tag `v0.5.0-2` is kept as the compatibility baseline (the
compatibility workflow builds it). An `alpha` tag of a commit on `main` is
a real release: under tag authority it is built, signed, notarized and
**published** as a pre-release once every check passes, without any
approval. To build installers without a release, use the packaging
workflow instead.

## One-time provisioning

The repository does not contain any signing key. A maintainer creates the
updater key pair locally and stores it only in GitHub's encrypted settings:

```sh
mkdir -p ~/.config/deckpilot/signing && chmod 700 ~/.config/deckpilot/signing
pnpm --filter @deckpilot/desktop tauri signer generate -w ~/.config/deckpilot/signing/updater.key
```

1. Store the key and its password as repository secrets without echoing
   them (`gh` prompts for the password and stores it without a trailing
   newline):

   ```sh
   gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.config/deckpilot/signing/updater.key
   gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD
   ```
2. Store the public key as the repository **variable**
   `DECKPILOT_UPDATER_PUBKEY`; it is compiled into release builds:

   ```sh
   gh variable set DECKPILOT_UPDATER_PUBKEY < ~/.config/deckpilot/signing/updater.key.pub
   ```
3. Keep an offline backup of the private key. Losing it means existing
   installations can no longer verify updates; publishing it lets anyone sign
   updates.
4. Store the plugin registry's root role as the repository **variable**
   `DECKPILOT_REGISTRY_ROOT_PUBKEYS`: the content of `keys/roots.json` of
   `knittingcode/deckpilot-plugins` (public keys and threshold, not a
   secret; `crates/deckpilot-plugin-registry/PUBLISHING.md`). Every release
   ships the plugin Marketplace and compiles it into the agent as the trust
   anchor of the official registry; the `prepare` job **refuses a release
   without it**, and the build fails on a malformed one.

### macOS: Developer ID signing and notarization

Required for a macOS release. The workflow **refuses to build macOS
releases** without it, unless the repository variable
`DECKPILOT_ALLOW_UNSIGNED_MACOS` is set to `true` as a deliberate decision.

Why it matters beyond Gatekeeper: the background agent keeps the database
key in the Keychain, and the Keychain grants access to the agent's code
identity. An unsigned (or ad-hoc signed) agent gets a new identity with
every update, so macOS asks for the login keychain password after each
update (verified; see [security.md](security.md#system-key)). A Developer ID
signature keeps the identity stable across releases — together with the
agent's fixed signing identifier, `io.github.knittingcode.deckpilot.agent`,
which comes from an `Info.plist` embedded in the agent executable
(`apps/agent/Info.plist`; never change it). Without it, `codesign` would
derive the identifier from the build's UUID and change it in every release.

Credentials (Apple Developer Program; notarization with an App Store Connect
API key):

| Name | Kind | Content |
| ---- | ---- | ------- |
| `APPLE_CERTIFICATE` | secret | the *Developer ID Application* certificate with its private key, exported as `.p12`, base64-encoded |
| `APPLE_CERTIFICATE_PASSWORD` | secret | the `.p12` password |
| `APPLE_API_KEY` | secret | the App Store Connect API **private key** (`AuthKey_….p8` content, or its base64 encoding) |
| `APPLE_SIGNING_IDENTITY` | variable | `Developer ID Application: Name (TEAMID)` |
| `APPLE_TEAM_ID` | variable | the team identifier |
| `APPLE_API_KEY_ID` | variable | the API key's ID |
| `APPLE_API_ISSUER` | variable | the API key's issuer ID |

(The Tauri bundler's own `APPLE_API_KEY` environment variable means the key
*ID*; the workflow writes the private key to a file and passes it as
`APPLE_API_KEY_PATH`, with `APPLE_API_KEY_ID` under the bundler's name.)

What the release workflow does on macOS:

1. The Tauri bundler imports the certificate into a temporary keychain and
   signs inside out: the bundled agent, the app executable and the app
   bundle, each with the hardened runtime (`bundle.macOS.hardenedRuntime`)
   and **no entitlements** — DeckPilot needs none (USB HID access through
   IOKit, the login Keychain, Touch ID through LocalAuthentication and the
   system WebKit all work under the hardened runtime without them). The app
   uses the system WebKit, so there are no embedded frameworks.
2. The bundler submits the app to Apple's notary service, **waits for the
   result**, fails the build unless it is *Accepted* (printing Apple's log),
   and staples the ticket to the app. The updater archive (`.app.tar.gz`) is
   made from the stapled app and signed with the updater key as before.
3. The workflow notarizes the disk image the same way
   (`.github/scripts/notarize.sh`: `notarytool submit --wait`, anything but
   *Accepted* fails), staples it and replaces the uploaded image in the
   draft release.
4. `.github/scripts/verify-macos-app.sh` checks the app on disk, the app in
   the updater archive and the app in the disk image: a strict signature over
   the bundle, every executable signed by `APPLE_TEAM_ID` with the hardened
   runtime, no entitlements on any Mach-O file
   (`tools/ci/check-macos-entitlements.sh`; the one exception, the plugin
   host, which every release contains, is below), the agent's and the
   plugin host's fixed identifiers,
   Gatekeeper's assessment (`spctl`) and the stapled ticket
   (`stapler validate`). If the bundler skipped notarization (for example
   because of incomplete credentials), this step fails the release.

The *Apple signing check* workflow (`apple-signing-check.yml`) checks the
credentials without a release: the certificate provides exactly the
configured identity of the configured team, a throwaway executable signs
with it (hardened runtime, secure timestamp), and Apple's notary service
accepts the API key. It runs in the `production-release` environment, so
only on a release tag (and, with required reviewers, only after a reviewer
approves the deployment):
`gh workflow run "Apple signing check" --ref v<version>`. With
`-f notarize=true` it also submits that throwaway executable for
notarization; this records a submission in the developer account. On any
other ref the environment refuses the job before a secret is read.

### Packaging the plugins

Every release ships the plugin Marketplace. The release workflow (and the
*Packaging* workflow, which checks the same configuration unsigned on pull
requests and on the tagged commit) builds, per target:

- the bundled first-party plugins of `plugins/first-party/bundled.json`
  ([plugins/first-party/README.md](../plugins/first-party/README.md)) with
  their `pins.json`, and the plugin host from `plugins/runtime` for the
  target (`tools/ci/stage-plugin-runtime.sh`);
- the agent with the `plugins` feature, `DECKPILOT_BUNDLED_PINS` (the pins
  compiled in) and, in the release only,
  `DECKPILOT_REGISTRY_ROOT_PUBKEYS` (the registry's root role, required;
  the *Packaging* workflow never reads a production variable, so its
  agent embeds no roots and uses no registry);
- `tools/release-pipeline/check-bundled-plugins.sh` on the staged plugins
  and that agent (for the cross-compiled Intel macOS agent from the
  executable's bytes, `--without-running`); the release also checks that
  the agent embeds exactly the configured roots;
- the frontend with `VITE_DECKPILOT_PLUGINS=1` (the Plugins page), and the
  bundle with `tauri.plugins.conf.json` on top of
  `tauri.release.conf.json` (the host as a second external binary,
  `bundled/` as a resource), on macOS also `tauri.plugins.macos.conf.json`.

`tools/ci/check-packages.sh` requires the result in every package: the
host next to the agent (`/usr/bin/deckpilot-plugin-host` in the `.deb`,
`.rpm` and AppImage, `deckpilot-plugin-host.exe` next to the agent in the
MSI and NSIS installers, `Contents/MacOS/deckpilot-plugin-host` and only
there on macOS), and `bundled/` in the application's resources
(`/usr/lib/DeckPilot/bundled`, the installation directory on Windows,
`Contents/Resources/bundled`) holding exactly the plugins of
`bundled.json`, checked against their pins and the pins compiled into the
package's agent. The packaging matrix records this as
`plugin_host_install` in [targets.toml](distribution/targets.toml).

`deckpilot-dev package` with `DECKPILOT_RELEASE_PLUGINS=1` builds the
same layout locally; without the variable it builds with
`tauri.release.conf.json` alone.

On macOS the host needs one entitlement under the hardened runtime,
`com.apple.security.cs.allow-unsigned-executable-memory`
(`apps/desktop/src-tauri/entitlements/plugin-host.entitlements`): wasmtime
makes its compiled plugin code executable with `mprotect`, without
`MAP_JIT`, and the hardened runtime kills it otherwise; `allow-jit` is
not enough. Only the host gets it; the app and the agent keep none. Why
this one and not `allow-jit`:
[marketplace/distribution.md](marketplace/distribution.md#macos-the-plugin-hosts-entitlement).
The steps on macOS:

1. The host is staged at
   `apps/desktop/src-tauri/binaries/macos/deckpilot-plugin-host` (not as an
   external binary: the bundler signs every external binary with the
   app's entitlements, which are none).
2. With `APPLE_SIGNING_IDENTITY` set (the identity the bundler signs the
   app with, or `-` for an ad hoc test package),
   `tools/ci/sign-macos-plugin-host.sh` signs it with that identity, the
   hardened runtime, a secure timestamp, the identifier
   `io.github.knittingcode.deckpilot.plugin-host` and exactly that
   entitlements file, then checks the result
   (`tools/ci/check-macos-entitlements.sh --plugin-host`). The identity
   must be in the keychain search list (or `SIGN_KEYCHAIN`); the script
   never imports a certificate. `APPLE_CERTIFICATE` without
   `APPLE_SIGNING_IDENTITY` is refused, because the bundler would sign the
   app and leave the host unsigned. Without either, the package is
   unsigned like any local package and the host keeps the linker's ad hoc
   signature.
3. `tauri.plugins.macos.conf.json` (on top of `tauri.plugins.conf.json`)
   copies the signed host into `Contents/MacOS` as it is
   (`bundle.macOS.files`); the bundler signs the agent and the app (no
   entitlements, hardened runtime) around it and notarizes the whole.
4. After bundling, `tools/ci/check-macos-entitlements.sh` checks the app:
   exactly that entitlement on exactly `Contents/MacOS/deckpilot-plugin-host`,
   none on the app, the agent or any other Mach-O file.
   `verify-macos-app.sh` applies the same check to a release and also
   requires the host's identifier when the host is present.

In the release workflow's macOS builds, the step *Sign the plugin host
(macOS)* does step 2 before the bundler runs. The bundler imports
`APPLE_CERTIFICATE` only into a keychain of its own, during bundling, so
this step alone gets the certificate and its password: it imports them
into a temporary keychain (`.github/scripts/apple-certificate.sh`, which
also checks that the certificate provides exactly `APPLE_SIGNING_IDENTITY`
of `APPLE_TEAM_ID`), signs the host with `SIGN_KEYCHAIN` set to it, and
deletes the keychain when the step ends, whatever the outcome. The
certificate is never printed. Afterwards `verify-macos-app.sh` **requires**
the host in the app, the updater archive and the disk image: signed by the
team with the hardened runtime and a secure timestamp, its identifier, and
exactly its entitlement. A release with `DECKPILOT_ALLOW_UNSIGNED_MACOS`
signs nothing, and the host keeps the linker's ad hoc signature like the
rest of that unsigned app.

The *Packaging* workflow's macOS job, which has no identity, signs the
host ad hoc (`APPLE_SIGNING_IDENTITY=-`) with the same script, so the
bundle it checks has the release's layout and entitlements, and runs
`tools/ci/check-macos-entitlements.sh` on the built app.

### Windows: Authenticode (not yet provisioned)

Installers are not Authenticode-signed; SmartScreen warns on first start.
Signing needs a code-signing certificate (or a cloud signing service) and
`bundle.windows.signCommand` or `certificateThumbprint` in the Tauri
configuration. The updater signature does not depend on it. Windows has no
per-application access list on the Credential Manager, so unsigned updates
do not affect the system-managed database key.

The updater signature is independent of all platform signatures.

## Checking the signing configuration

Without building or publishing anything:

- **In CI, without secrets:** *Updater signing keys match*, the required
  check of the *Signing check* workflow (`.github/workflows/signing-check.yml`,
  every pull request, every push to `main`), uses no secret
  (`.github/scripts/updater-key-pair-fixtures.sh`). It checks that the
  release public key pinned in `.github/updater.pub` is a well-formed
  Ed25519 minisign key and that the repository variable
  `DECKPILOT_UPDATER_PUBKEY` (compiled into release builds) is that key
  (required on `main`; pull requests from forks may not see the variable),
  and that `.github/scripts/updater-key-pair.py` accepts and refuses the
  committed throwaway keys in `.github/scripts/fixtures`. It runs the same
  way for pull requests from this repository, from forks and from
  Dependabot. `tools/release-pipeline/test-updater-key-pair.sh` also tests
  the script with keys freshly made by the Tauri CLI.
- **In the release, with the real key:** the release workflow's `prepare`
  job, in the `production-release` environment, first runs
  `updater-key-pair.py --pinned .github/updater.pub --require-variable`:
  the secret key decrypts with its password, and its key ID and public key
  equal the pinned key and the variable. *wrong password or key* means the
  two secrets do not belong together. It runs before any toolchain,
  dependency or build step of the job, and the release stops there if it
  fails. A new release key means a new `.github/updater.pub` (reviewed like
  any change) together with the variable.
- **Secret isolation:** `tools/release-pipeline/check-secret-isolation.py`
  (run by the *Release pipeline tests*) refuses any workflow that pull
  requests or merge queue groups trigger and that references a signing
  secret, any job with a signing secret outside `production-release`, and
  the triggers `pull_request_target` and `workflow_run`.
- **Locally:** sign a throwaway file with your key (the password is read
  without echo and never appears in the command line) and verify it against
  the public key:

  ```sh
  printf 'test\n' > /tmp/deckpilot-signing-test.bin
  read -rs "TAURI_SIGNING_PRIVATE_KEY_PASSWORD?Password: " && export TAURI_SIGNING_PRIVATE_KEY_PASSWORD; echo
  pnpm --filter @deckpilot/desktop tauri signer sign -f ~/.config/deckpilot/signing/updater.key /tmp/deckpilot-signing-test.bin
  unset TAURI_SIGNING_PRIVATE_KEY_PASSWORD
  DECKPILOT_UPDATER_PUBKEY="$(cat ~/.config/deckpilot/signing/updater.key.pub)" \
    cargo run -p deckpilot-dev -- verify-signature /tmp/deckpilot-signing-test.bin /tmp/deckpilot-signing-test.bin.sig
  rm /tmp/deckpilot-signing-test.bin /tmp/deckpilot-signing-test.bin.sig
  ```

  (`read -rs "VAR?prompt"` is zsh; in bash use `read -rsp "Password: " VAR`.)

## Version management

The version in `[workspace.package]` of the root `Cargo.toml` is the one
authoritative source: every crate, including the agent, inherits it.
`apps/desktop/package.json`, `apps/desktop/src-tauri/tauri.conf.json` (the
version the updater artifacts are signed for), the workspace's entries
in `Cargo.lock` and `docs/generated/facts.json` repeat it; `deckpilot-dev set-version <version>` writes all
of them and `deckpilot-dev check-versions [--tag <tag>]` refuses any
difference (CI runs it; the tag gate runs it with the tag).

Notes go into `CHANGELOG.md`, either under `## [Unreleased]` or directly
into the section of the version being developed (`## [X.Y.Z] - Unreleased`).
A pre-release uses the notes of its `X.Y.Z` section.

`deckpilot-dev prepare-release <version>` prepares a release as a pull
request and **never creates a tag**:

1. refuses a malformed version (the tag grammar above, and the MSI limits),
   an existing tag, a version not newer than every existing `v*` tag (local
   or on `origin`), an existing branch, and uncommitted changes;
2. creates `release/prepare-v<version>` from `origin/main`;
3. moves the `## [Unreleased]` notes into the `X.Y.Z` section (a stable
   release dates it, `## [X.Y.Z] - YYYY-MM-DD`; a pre-release keeps
   `- Unreleased`) and refuses a release without notes;
4. `set-version <version>` (which also sets the version of
   `docs/generated/facts.json`; [public documents](#public-documents)),
   then `check-versions --tag v<version>`, as the tag gate will check it;
5. commits only the five version files and the facts file, pushes the
   branch and opens the pull request (`gh pr create`). `--local` stops
   after the commit.

Before the pull request is merged, the release's bundled plugins are
recorded in `plugins/first-party/released-pins.json`
([plugins/first-party/README.md](../plugins/first-party/README.md),
"Versions"), as a commit on the same branch, built on macOS from the
release branch:

```sh
plugins/first-party/build.sh --out target/bundled-plugins
tools/release-pipeline/check-released-pins.sh --record <version> \
  target/bundled-plugins/bundled/pins.json --platform macos \
  --source "plugins/first-party/build.sh at the release commit"
```

From then on `check-bundled-plugins.sh` (every package and release build)
and the *Plugins in the agent* workflow refuse a bundled plugin with the id
and version of a released one but other files: an installation upgraded
from that release would keep its copy and show it as broken. The release's
own macOS builds compare their pins with the recorded ones, so a build
that is not reproducible fails before anything is published. After
publication, the pins in the published app
(`DeckPilot_aarch64.app.tar.gz`, `Contents/Resources/bundled/pins.json`)
are the authority; the Linux and Windows pins (`bundled/pins.json` in the
`.deb` and the MSI) may be added with `--platform linux` and
`--platform windows`.

After the pull request is merged, a maintainer tags **that commit** with
the [pre-tag check](#the-pre-tag-check) once the required checks have
passed on it; pushing the tag starts the release workflow. A bare
`git tag`/`git push` is not part of the procedure: it races main's CI.

## Public documents

README.md, SECURITY.md, CONTRIBUTING.md, `docs/` and the website state
facts that change with the code and with releases. They are not typed in
twice, and they state what is *published*, never what is only on `main`:

| What | Source | Where it is stated |
| --- | --- | --- |
| What this source tree contains: version, IPC protocol, database schema, plugin API, built-in modules and their action types, bundled plugins (id, version, names and descriptions in English and Polish), device models and their verification, installers, release switches (terminal sessions on Windows) | the code and data files, exported by `cargo run -p deckpilot-dev -- export-facts` into [`docs/generated/facts.json`](generated/facts.json) | nowhere directly: it becomes the facts of the next release |
| What a published release contains: the same facts, of its tagged commit | the `facts` of its `release-meta.json` (`release-meta.sh` copies the tagged commit's facts file, after checking it names the release's version), committed after the publication as `website/src/data/release-facts/<version>.json` | README blocks `<!-- facts:modules -->`, `facts:plugins`, `facts:devices` (from the newest of those files; `python3 tools/docs/public_docs.py render`), and the website (modules, bundled plugins, devices, installer formats; `website/src/lib/facts.ts`) |
| Which release is the latest | GitHub Releases | the website's download page (read when it is built); documents link [`/releases/latest`](https://github.com/knittingcode/deckpilot/releases/latest) and never name it |

A change on `main` (a new bundled plugin, a release switch turned on)
therefore reaches the README and the website only when a release
publishes it. The website reads the facts of the release it offers from
that release's `release-meta.json`, then from its committed file; a
release with neither fails the website build, so the previous deployment
stays online. 0.22.1 was published before `release-meta.json` carried
facts: its file was exported from its tag and is checked against its pins
in `plugins/first-party/released-pins.json`, like every such file. The
website's module and plugin descriptions are translated text keyed by id
(`moduleTexts`, `pluginTexts` in `website/src/i18n/{en,pl}.ts`).

When to regenerate:

- **A change to a module, a bundled plugin, a device model, the packaging
  matrix, a protocol, the schema, the plugin API level or a release
  switch**: run `cargo run -p deckpilot-dev -- export-facts` and commit
  the file. If a module or bundled plugin is new, give it English and
  Polish text in the website's dictionaries.
- **`set-version`** (and so `prepare-release`) sets the facts file's
  version; `check-versions` and the tag gate refuse one that differs.
- **After a stable publication**, in one pull request:
  ```sh
  gh release download v<version> --pattern release-meta.json --output - \
    | jq '.facts' > website/src/data/release-facts/<version>.json
  echo v<version> > tools/release-pipeline/compat-baseline
  python3 tools/docs/public_docs.py render
  ```
  Nothing else in the documents names the release.

What gates what:

| Check | Where | Fails when |
| --- | --- | --- |
| `the_committed_facts_are_current` (`tools/dev/src/facts.rs`) | Rust job (required) | `docs/generated/facts.json` differs from a fresh export |
| *Public docs in sync* (`tools/docs/public_docs.py check`, its own tests `tools/docs/test_public_docs.py`) | CI, every pull request | a generated block is not what the newest release facts give; a DeckPilot version (written "DeckPilot X.Y.Z", a tag, or the version of a release or of the next ones; plugin, crate and toolchain versions are not checked) is not in [`tools/docs/version-literals.txt`](../tools/docs/version-literals.txt) with the reason it is historical; a line calls a version the latest or current one, or says nothing is published; a relative link or anchor, or a link to this repository's `blob/main` files from a document, the website or the app, is broken; the website lacks English or Polish text for a module or plugin it may show; release facts differ from the release's pins; the newest release facts are not those of `compat-baseline` |
| `check-versions` | CI, tag gate | the facts file names another version |
| `release-meta.sh` | release workflow | the facts file is missing or names another version |
| Website build | Website workflow | the release on offer has no facts |
| *Release consistency* (`tools/docs/release_consistency.py`) | daily, not required | the latest stable release has no `release-meta.json`; the repository has no release facts of it, or other facts than its `release-meta.json`; a published release has no CHANGELOG section; `compat-baseline` is not the latest stable tag; `released-pins.json` lacks the latest release. Draft releases are reported, not deleted |

## Release steps

1. `cargo run -p deckpilot-dev -- prepare-release <version>` (see
   [version management](#version-management)), review and merge the pull
   request.
2. Tag the merge commit with the [pre-tag check](#the-pre-tag-check), which
   waits for main's CI on it and creates and pushes the tag only if the
   release gate will accept it:
   `tools/release-pipeline/pre-tag.sh <version> <sha> --wait 60 --push`.
   Never tag with a bare `git tag`/`git push`: a tag pushed while main's CI
   is still running is refused by the gate.
   Only the release identity can create the tag
   ([release authorization](#release-authorization)); pushing it is the
   authorization of the whole release.
3. **Stage A** (automatic, no user can see anything yet):
   - validates the tag (see [the tag gate](#release-tags-and-the-tag-gate));
   - checks that updater signing is configured, that `CHANGELOG.md` has
     notes for the version (they become the release notes and the notes
     shown by the in-app updater), that macOS signing is configured (or
     explicitly waived), and that the plugin registry's root keys
     (`DECKPILOT_REGISTRY_ROOT_PUBKEYS`) are set;
   - runs the full installer checks of the *Packaging* workflow on the
     tagged commit, unsigned and without any secret (`packaging` job, which
     calls `.github/workflows/packaging.yml`): Linux `.deb`, AppImage and
     `.rpm`, Windows NSIS and MSI, the macOS `.app`, its updater archive
     and disk image (the runner's architecture), built with the release
     configuration, the distribution channel `github` and a throwaway
     updater key, checked by `tools/ci/check-packages.sh` (names, versions,
     layout, application, bundled agent, plugin host and bundled
     first-party plugins, udev rule, AppImage `AppRun`,
     macOS `Info.plist`, icon and the disk image's Applications link,
     updater signatures, and in every package's copy of the application
     the compiled distribution record — channel `github`, the version, no
     development override — and the package format the bundler patched in,
     docs/distribution/README.md section 2.2).
     The draft, and with it every signed build and the publication, waits
     for them. The called workflow builds the run's commit, which the gate
     checked is the tag's (`RUN_SHA`): a tag moved after the push is
     refused. The job passes the gate's `prerelease` and `msi_version`
     (inputs `prerelease` and `msi-version`), so a pre-release builds no
     `.rpm` (RPM refuses `-` in versions) and its MSI gets the same numeric
     version as the signed build (WiX refuses `0.6.0-alpha.1`);
   - runs the real-binary compatibility matrix against the previous release
     (`tools/compat/matrix.sh`, baseline in
     `tools/release-pipeline/compat-baseline`, the latest published
     release; the Compatibility workflow uses the same file): database
     migration and IPC in both directions, on the tagged commit. Once a
     release is published, the file moves to its tag
     ([compatibility.md](compatibility.md#versions-involved));
   - creates the **one** draft release of the tag for exactly the gate's
     commit (`tools/release-pipeline/create-draft.sh`). It refuses a tag
     that already has a published release (a published release is never
     rebuilt, replaced or given new assets) and a draft built from another
     commit (a moved or reused tag); a draft of the same commit is reused
     by a re-run;
   - builds the agent and the app for Linux (x86_64), macOS (Apple silicon
     and Intel) and Windows (x86_64), bundling the agent as an external
     binary, with the plugin host and the bundled first-party plugins
     ([packaging the plugins](#packaging-the-plugins)), and uploads to that
     draft (the builds never create a release);
   - signs updater artifacts; each build also hands its update-manifest
     entries (target keys, asset names, signatures) to a single job that
     assembles the manifest once, after all builds, and attaches it —
     `latest.json` for a stable release, `prerelease.json` for a
     pre-release, never both (the update channels, see
     [updates.md](updates.md#channels-and-discovery)): concurrent merges by
     the builds could lose entries. It fails if a platform or package type
     is missing, if two builds claim the same entry or if an asset is not in
     the draft (`tools/ci/assemble-latest-json.sh`, tested on every pull
     request with fake signed packages by `tools/ci/test-latest-json.sh`);
   - checks that the built app embeds the configured updater public key;
   - builds with `DECKPILOT_DISTRIBUTION_CHANNEL=github` and checks the
     distribution record compiled into the built app (and into the agent,
     once it links `deckpilot-distribution`), read from the binary with
     `tools/ci/check-packages.sh record`: channel `github`, no compiled
     package format (the bundler adds it per package), the release's
     version, no development override. The record is handed to the
     verify job;
   - on macOS, verifies code signature, agent identity and notarization when
     signing is configured. The Developer ID certificate is put into the
     environment only right before the bundler runs and removed after it,
     so dependency installation scripts and the agent build never see it;
   - records what each build's installers actually carry, measured on the
     files (`codesign`/`stapler` on macOS, `Get-AuthenticodeSignature` on
     Windows, nothing on Linux), and fails if signing was configured but a
     macOS build is not signed or not notarized
     (`tools/release-pipeline/release-meta.sh`). The record becomes
     `release-meta.json` (tag, version, channel, commit, manifest, code
     signature and notarization per build) and a *Code signing* table in the
     release notes; a build without a platform signature is listed as
     **unsigned** — never claimed otherwise. Windows installers stay
     unsigned until Authenticode credentials are provisioned.
     `release-meta.json` also lists the release's files as `artifacts`
     (after the existing fields, which are unchanged): per installer or
     updater file its name, size, SHA-256, packaging-matrix entry, Rust
     target, platform, architecture, package format, distribution channel
     (from the build's record), update provider and updater signature
     (`tools/release-pipeline/release-artifacts.py`). It fails if a target
     of `docs/distribution/targets.toml` that ships in this release lacks
     an asset, if a file belongs to no target, or if a build's record names
     another channel or version. The downstream distribution jobs
     (`distribute.yml`, not yet written) read the release from this list;
     they can never write it (`check-workflow-gate.py --downstream`: a
     read-only token, no release upload, edit or delete, no tag push, not
     in `production-release`, no updater key);
   - attests build provenance for every artifact
     (`gh attestation verify <file> --repo knittingcode/deckpilot`);
   - downloads the draft, verifies the manifest and every signature with
     `deckpilot-dev verify-release` — including that each signature names
     the announced version, which installations require
     (`requireSignedVersion`, the protection against downgrade attacks) —
     refuses the other channel's manifest, checks that the manifest has an
     entry for every platform and package type (macOS app on both
     architectures, Linux AppImage, `.deb` and, for stable releases,
     `.rpm`, Windows MSI and NSIS), attaches `SHA256SUMS` and checks that
     every required asset is in the draft and nothing else is: no plugin
     package, no registry metadata, no asset outside the application's
     allowlist (`tools/release-pipeline/check-assets.sh --final`;
     [marketplace/distribution.md](marketplace/distribution.md)).
4. **Stage B** (automatic): the *Publication gate* job checks again that
   the `production-release` environment is protected and that the release
   is authorized (see below: under tag authority, that the tag ruleset
   still restricts the creation of `v*` tags); the *Publish and verify* job
   then checks the draft again
   (`tools/release-pipeline/publish.sh`) — exactly one release for the tag,
   the tag still points to the built commit, every required asset and
   nothing of the other channel or outside the application's allowlist,
   `SHA256SUMS` covers exactly the assets and
   matches each of them, `release-meta.json` names this tag, version,
   channel, manifest and commit, every updater signature verifies, the
   manifest announces this version with an update for every platform and
   package type and points only to assets of this tag, each platform to
   its own application updater package, the notes are not
   empty — and only then publishes it in **one** update (the repository
   has immutable releases enabled, so nothing of a published release can
   be changed afterwards; every asset is uploaded while it is a draft):
   alpha, beta and rc as a GitHub **pre-release** (never latest); a stable
   version as a release, marked **latest** only if it is newer than every
   published stable release (a fix of an older line is not). Finally it
   verifies the published release as users get it
   (`tools/release-pipeline/verify-published.sh`): every asset downloads
   from its public URL and matches `SHA256SUMS`, the channel's manifest URL
   (`releases/latest/download/latest.json` for the latest stable release,
   the release's own `prerelease.json` otherwise) announces the version and
   points only to verified assets, and the stable channel never announces a
   pre-release.
5. **Website** (automatic, stable releases only): once *Publish and
   verify* has succeeded, the *Rebuild the website* job (`website`) starts
   the website workflow on `main` (`gh workflow run website.yml --ref main`),
   so the download page offers the new version within minutes. A release
   published with the workflow token raises no `release` event for other
   workflows, so the website workflow would otherwise wait for its daily
   run. The job has only `actions: write`, checks out nothing, uses no
   environment and no secret; the deployment runs from `main`, the only
   branch the `github-pages` environment accepts. Pre-releases, and runs
   whose publication or verification failed, do not start it. If it fails,
   the release is unaffected: run `gh workflow run website.yml --ref main`
   (or wait for the daily run at 04:23 UTC).

Nothing is published unless the release is authorized (a protected `v*`
tag, or a reviewer's approval in the reviewer model); a partial or
unverified draft is never published, and a pre-release never becomes the
stable release.

### Publication gate and signing environment (repository settings)

The protected deployment environment is **`production-release`**. Three
jobs run in it:

- *Check configuration and release notes* (`prepare`) and the four
  *Build* jobs: the only jobs that read the signing secrets
  (`TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`,
  `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_API_KEY`);
- *Publish and verify* (`publish`): the only job that publishes.

`tools/release-pipeline/check-workflow-gate.py` refuses any other job in
the environment and any job outside it that references a signing secret.
Under tag authority (the current model) these jobs run without approval.
Only in the alternative reviewer model does a release ask for approval
three times: before `prepare`, before the builds (one approval covers the
four pending build jobs), and before publication.

The workflow does not create or change the environment. GitHub creates a
named environment, **unprotected**, the first time a job refers to it, so
its mere existence proves nothing. Therefore the *Protected release
environment* job (`environment-gate`) runs right after the tag gate and
**before any job that names the environment or reads a secret**: it names
no environment, reads no secret, has `contents: read` only, and runs
`tools/release-pipeline/check-environment.sh production-release`, which
requires that

- the environment **exists** (a missing one is never created by this job)
  and administrators **cannot bypass** it;
- its deployment policy allows **tags `v*` and nothing else**: *Selected
  branches and tags* (not *Protected branches*, not *No restriction*), with
  exactly one rule, of type tag, named `v*`;
- every deployment is **authorized**: either by at least one required
  reviewer, or, without reviewers, by an active tag ruleset that restricts
  the creation, update and deletion of `v*` tags and that the workflow's
  token cannot bypass ([release authorization](#release-authorization)).

Otherwise it fails and nothing else runs: `prepare`, the builds and
`publish` need it (directly or through `needs`), so no signing secret is
read and GitHub never gets to create the environment unprotected. A
release pushed before the owner has set the environment up therefore stops
at this job (re-run it once the environment is in place). The *Publication
gate* job runs the same check again right before publication, in case the
environment was changed while the release waited.
`tools/release-pipeline/check-workflow-gate.py` refuses a workflow in which
any job that uses the environment or a secret other than `GITHUB_TOKEN`
does not need `environment-gate` directly, or has an `if:` with `always()`,
`failure()` or `cancelled()` (including `!cancelled()`): such a condition
would run the job although the environment gate failed or was skipped, so
these jobs keep GitHub's implicit `success()` and fail closed. The cases (missing,
auto-created without rules, wait timer only, no tag restriction, branch or
extra rules, unreadable policies) are tested by
`tools/release-pipeline/test-publication.sh`. Until the secrets are moved (below), the
jobs keep reading the repository-level secrets — a job in an environment
sees repository secrets too, and environment secrets take precedence over
repository secrets of the same name.

Current configuration (Settings → Environments → `production-release`):

- name `production-release`;
- **Required reviewers**: none (tag authority; see
  [release authorization](#release-authorization)). In the alternative
  reviewer model: the maintainers who may release (optionally *Prevent
  self-review*);
- **Allow administrators to bypass configured protection rules**: off;
- **Deployment branches and tags**: *Selected branches and tags*, the tag
  rule `v*` only (the workflow runs for a tag);
- **Environment secrets**: the five signing secrets (see the migration
  below).

Equivalent API calls for the reviewer model (an admin token; review before
running; for tag authority, leave out the two `reviewers` fields):

```sh
gh api -X PUT repos/knittingcode/deckpilot/environments/production-release \
  -F 'reviewers[][type]=User' -F "reviewers[][id]=$(gh api users/<maintainer> --jq .id)" \
  -F 'deployment_branch_policy[protected_branches]=false' \
  -F 'deployment_branch_policy[custom_branch_policies]=true'
gh api -X POST repos/knittingcode/deckpilot/environments/production-release/deployment-branch-policies \
  -f name='v*' -f type=tag
```

### Release authorization

Every job that reads a signing secret or publishes runs in the
`production-release` environment, which deploys tags `v*` only and cannot be
bypassed by administrators. Something must authorize each run. The release
gate (`tools/release-pipeline/check-environment.sh`, in *Protected release
environment* and again in *Publication gate*) accepts exactly two models and
blocks the release otherwise:

1. **Required reviewers** (the alternative, not in use). A reviewer
   approves each deployment of the run. GitHub asks once per job: *Check
   configuration and release notes*, *Build* (once for all four builds) and
   *Publish and verify*.
2. **Tag authority** (current, since 2026-11-14). `production-release`
   has no required reviewer;
   creating a `v*` tag is the single authorization, and the run continues
   to publication without stopping. The gate then requires, on every run,
   an active tag ruleset on `refs/tags/v*` (no exclusions) that restricts
   **creation**, **update** and **deletion**, and that the workflow's own
   token cannot bypass. Who may bypass it, the *release identity*, is
   visible to administrators only. The owner checks it with
   `tools/release-pipeline/check-tag-authority.sh` before removing the
   reviewers.

Both models fail closed. A release stays a draft unless every asset,
`SHA256SUMS`, `release-meta.json`, every updater signature and the
manifest check out (`publish.sh`, re-checked on the draft itself), and a
retry (*Re-run failed jobs*, or a `publish_only` run) goes through the same
checks. Branches and pull requests never get the secrets: the environment
refuses any ref other than a `v*` tag, and no workflow that pull requests
trigger references a signing secret (`check-secret-isolation.py`).

#### The release identity

Without reviewers, whoever can create a `v*` tag can sign and publish a
release, so creating `v*` tags is restricted. On this user-owned repository
a ruleset bypass can be granted to the **repository administrator role** or
to a **deploy key** (or a GitHub App).

**Chosen model: the repository administrator role** (owner decision,
2026-11-14). *Release tag protection* (`refs/tags/v*`) restricts creation,
updates and deletion and blocks force pushes; its only bypass actor is the
*Repository admin* role, bypass mode *always*. The repository is
user-owned and the owner is its only collaborator, so only the owner's
account can create release tags. Automation that acts with the owner's
credentials (Claude Code pushes with the owner's SSH key and uses the
owner's `gh` token) is deliberately part of that identity: it may push a
release tag when the owner has authorized that release. No separate
release account, deploy key or app is used.

The trust boundary is therefore: write access to the repository (the owner
only), the protected `main` (pull requests, squash merges, the six required
checks, no bypass), the tag gate (the tag's commit must be on `main` and
have passed the required checks) and the release checks before
publication. Accepted residual risks: anyone or anything holding the
owner's credentials can create a release tag, run code with the signing
secrets through it, or change the ruleset and the environment; a release
tag starts an automatic, immutable publication. Anyone later given
administrator access becomes a release identity too, and a collaborator
with write access only cannot create release tags.

A deploy key used only for tags, kept where every use needs the owner's
confirmation, is the stricter alternative if automation should no longer be
able to create release tags: make it the only bypass actor instead and
check with `check-tag-authority.sh deploy-key:<id>`.

#### Switching to tag authority

In this order, each step verified before the next:

1. Add *Restrict creations* to *Release tag protection* with the
   *Repository admin* role as its only bypass actor (bypass mode
   *always*). Keep *Restrict updates*, *Restrict deletions* and *Block
   force pushes*. (Done 2026-11-14.)
2. Run `REPOSITORY=knittingcode/deckpilot tools/release-pipeline/check-tag-authority.sh admin-role`
   with the owner's token. It must pass. (Passed 2026-11-14.) Do not test
   the restriction by pushing a trial tag: if it were accepted, the ruleset
   would keep it forever and start a release run.
3. Only after any release run still using the reviewer model has finished,
   remove the required reviewers of `production-release`. Keep the tag rule
   `v*`, "administrators cannot bypass" and the five environment secrets.
   The next release runs without approvals; its gate (*Protected release
   environment*, *Publication gate*) refuses to run if the tag ruleset is
   weakened later. (Done 2026-11-14. The *Release authorization* job of the
   *Signing check* workflow runs the same check on `main` and passed on
   `9f8a84a`.)

### Moving the signing secrets into the environment

Done by the owner, by hand, in this order. No step prints a secret; values
are typed or piped from the offline copies, never echoed or logged. This
migration is complete: the five secrets are environment secrets of
`production-release` and the repository-level copies have been deleted.
The steps are kept as the record and for a future re-provisioning; step 4
assumes the reviewer model, because under tag authority a release tag is
published without a stop.

1. **Create the environment** `production-release` as above (tag rule
   `v*`; required reviewers while the migration is validated).
2. **Re-enter each secret in the environment** (the values cannot be read
   back from the repository secrets; use the offline copies):

   ```sh
   env=production-release
   gh secret set TAURI_SIGNING_PRIVATE_KEY --env "$env" < ~/.config/deckpilot/signing/updater.key
   gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --env "$env"   # prompts, no echo
   gh secret set APPLE_CERTIFICATE --env "$env" < <path to the base64 .p12>
   gh secret set APPLE_CERTIFICATE_PASSWORD --env "$env"           # prompts
   gh secret set APPLE_API_KEY --env "$env" < <path to AuthKey_<id>.p8>
   gh secret list --env "$env"    # names and dates only
   ```

   The variables (`DECKPILOT_UPDATER_PUBKEY`, `APPLE_SIGNING_IDENTITY`,
   `APPLE_TEAM_ID`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER`,
   `DECKPILOT_ALLOW_UNSIGNED_MACOS`) are not secret and stay repository
   variables.
3. **Verify the protection**:

   ```sh
   gh api repos/knittingcode/deckpilot/environments/production-release \
     --jq '{reviewers: [.protection_rules[] | select(.type == "required_reviewers") | .reviewers[].reviewer.login], branch_policy: .deployment_branch_policy}'
   gh api repos/knittingcode/deckpilot/environments/production-release/deployment-branch-policies --jq '.branch_policies[] | "\(.type) \(.name)"'
   ```

   It must list at least one reviewer and only the tag rule `v*`.
4. **Run a non-publishing validation that uses the environment secrets.**
   Push an alpha tag of a `main` commit (or dispatch the release workflow
   for an existing alpha tag) and let **stage A only** run: approve
   `prepare` and the builds, which now read the environment secrets;
   check that the draft is complete (signed updater artifacts, notarized
   macOS builds, `release-meta.json`); then **reject** the *Publish and
   verify* deployment, or let it wait, so nothing is published. Discard
   the draft afterwards (`tools/release-pipeline/discard-draft.sh <tag>`).
5. **Only then, with the owner's explicit approval, remove the
   repository-level secrets** (`gh secret delete <name>` for each of the
   five). No workflow needs them any more: the required check *Updater
   signing keys match* uses no secret, and every job that reads a signing
   secret — the release's `prepare` and `build`, the *Apple signing check*
   and *Update continuity* — runs in `production-release`
   (`tools/release-pipeline/check-secret-isolation.py`). While the
   repository-level copies exist, a workflow on any branch that someone
   with write access pushes can still reference them; deleting them is
   what makes them unreachable outside the environment.

### Failure recovery

| What failed | State | What to do |
| ----------- | ----- | ---------- |
| The tag gate | nothing created | Fix the cause (wait for CI, tag a commit on `main`, fix the version) and push a **new** tag. A pushed `v*` tag cannot be deleted or moved: the *Release tag protection* ruleset blocks it for everyone except its only bypass actor, the *Repository admin* role ([the release identity](#the-release-identity)). Leave the refused tag; only the owner can remove one, and only if no release exists for it |
| Stage A (a build, signing, notarization, manifest, checksums) | a draft, possibly incomplete | Re-run the failed jobs (`gh run rerun <run-id> --failed`): the draft of the same commit is reused and its assets replaced. For a clean retry, discard the draft and run again: `tools/release-pipeline/discard-draft.sh <tag>` (refuses published releases; keeps the tag), then `gh workflow run release.yml --ref <tag>` |
| Protected release environment (`environment-gate`) | nothing created, no secret read | Set up `production-release` (above: tag rule `v*` only, no administrator bypass, and tag authority or required reviewers), then `gh run rerun <run-id> --failed` |
| Publication gate | a complete draft | Create or protect the `production-release` environment (above), then `gh run rerun <run-id> --failed` |
| Stage B before publishing | a complete draft, unpublished | Re-run the failed jobs, or `gh workflow run release.yml --ref <tag> -f publish_only=true` (skips stage A, publishes the existing draft after the same checks). Every check runs again; nothing is published until all pass |
| Stage B after publishing (verification of the public release) | published | Never delete a published release. Find the cause (for example an asset removed by hand), fix it without replacing published assets, and re-run: for an already published release of the same commit `publish.sh` changes nothing and only verifies again. If the release itself is wrong, publish a new version |

All of this is tested without GitHub by `tools/release-pipeline/test-publication.sh`
(releases kept by `gh-stub.sh`, public downloads served by `curl-stub.sh`):
draft creation and tag reuse, failed signing and notarization, missing
artifacts and manifests, channel isolation, the publication gate,
pre-release versus stable and latest, every check that keeps a draft
unpublished, idempotent re-runs and recovery.

### A release, command by command

The protected `production-release` environment and the release tag
protection are in place
([publication gate and signing environment](#publication-gate-and-signing-environment-repository-settings),
[release authorization](#release-authorization)). The version must be newer
than every existing `v*` tag, the
[latest release](https://github.com/knittingcode/deckpilot/releases/latest)
included (`gh release list` shows them; the unpublished draft of
`v0.6.0-alpha.2` is one of them). From an up-to-date, clean checkout of
`main`, as the release identity, with `<version>` the new version (for
example `<x.y.z>` or a pre-release `<x.y.z>-alpha.N`):

```sh
cargo run -p deckpilot-dev -- prepare-release <version>         # branch, commit, PR; no tag
gh pr checks --watch <pr-number>                                # the owner merges the PR
git fetch origin
sha=$(git rev-parse origin/main)                                # the merge commit
tools/release-pipeline/pre-tag.sh <version> "$sha"              # dry run: would the gate pass?
tools/release-pipeline/pre-tag.sh <version> "$sha" --wait 60 --push
                                                                # waits for main's CI, tags, pushes:
                                                                # the authorization; starts stage A
gh run watch "$(gh run list --workflow release.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
# No approval is asked for: stage B publishes the release as soon as
# every check of the draft has passed again.
```

Pushing the tag publishes the release; there is no later point at which
to stop it, so review the merged commit and the notes before tagging.

### Workflow hardening

- **Runs on tags only.** A push of a `v*` tag, or a manual run *on the
  tag* (`gh workflow run release.yml --ref <tag>`). Started on a branch,
  the gate refuses it (`RELEASE_REF` must be `refs/tags/<tag>`) before any
  job that holds a secret, and the environment's deployment rule allows
  tags `v*` only.
- **Pinned actions.** Every action is pinned to a commit SHA (with its
  version as a comment); update the SHA, not the comment, when upgrading.
- **No foreign caches next to secrets.** The jobs in `production-release`
  restore no cache (no Rust cache, no pnpm store cache): caches are written
  by other workflows, pull requests included, and must not feed a signed
  build. Release builds are therefore slower.
- **Timeouts** on every job.
- The Tauri bundler, which signs, runs the frontend build of the tagged
  commit's locked dependencies in the build job; that is inherent to
  signing during bundling. The lockfile is frozen and the commit is
  reviewed and on `main`.

`tools/release-pipeline/check-workflow-gate.py` enforces the timeouts, the
pins and the absence of caches in the environment's jobs, next to the
dependency and permission rules.

### Dependency on the packaging workflow

The builds still run in this workflow's `build` job. A reusable packaging
workflow (`workflow_call`) is being added to CI separately; once it exists,
the `build` job can call it with the draft's release ID and the gate's
outputs, keeping every job behind `validate-tag`.

## Status

The updater signing key pair and the Apple Developer ID and notarization
credentials are provisioned as environment secrets of `production-release`
only (the repository-level copies have been deleted); the release's
`prepare` job and the *Apple signing check* verify them on a release tag.
Releases are authorized by tag authority; the *Release authorization* job
of the *Signing check* workflow verified the setup on `main` at `9f8a84a`
([run 43609631711](https://github.com/knittingcode/deckpilot/actions/runs/43609631711)).

The published releases are listed on the
[Releases page](https://github.com/knittingcode/deckpilot/releases) (the
[latest release](https://github.com/knittingcode/deckpilot/releases/latest)
is the newest stable one), each with its notes and a section in
[CHANGELOG.md](../CHANGELOG.md). The first ones are recorded here as the
history of the pipeline.

**`v0.6.0-alpha.3` was published**, the first release published by this
pipeline: stage A and stage B ran end to end on the tag
(`b0b23de`, [run 43635644507](https://github.com/knittingcode/deckpilot/actions/runs/43635644507)),
and the release was published on 2026-11-14 as a GitHub **pre-release**
(not latest), immutable, with 17 assets: both macOS builds Developer ID
signed (team `PUB9L83UMZ`) with the hardened runtime, notarized, stapled
and accepted by Gatekeeper; updater signatures, `SHA256SUMS`,
`release-meta.json` and `prerelease.json` verified before and after
publication. Windows and Linux builds are not code-signed (Windows code
signing is not provisioned). Its `release-meta.json` predates the
`artifacts` list; releases from now on add it after the other fields,
which stay as they were (`tools/release-pipeline/test-publication.sh`
regenerates alpha.3's file and notes from the same inputs and compares
them byte for byte).

Earlier tags were never published: `v0.6.0-alpha.2` (`13cabe6`,
[run 43597399166](https://github.com/knittingcode/deckpilot/actions/runs/43597399166))
passed stage A, but its *Publish and verify* deployment was cancelled when
the required reviewers were removed; `v0.6.0-alpha.1` failed in stage A.

**`v0.6.0` was published**, the first stable release
(`5aa71a8`, [run 44099788378](https://github.com/knittingcode/deckpilot/actions/runs/44099788378)):
published on 2026-11-17 as the **latest** release, not a pre-release,
immutable, with 19 assets including the `.rpm` and `latest.json`, the
first manifest of the stable channel. After publication, the release API
and `/releases/latest` named `v0.6.0`; every asset matched `SHA256SUMS`
and its build provenance attestation; `deckpilot-dev verify-release`
verified the manifest and the 11 updater signatures; both macOS disk
images and apps were Developer ID signed (team `PUB9L83UMZ`), notarized,
stapled and accepted by Gatekeeper. Windows and Linux builds are not
code-signed. Installations on the pre-release channel are offered 0.6.0
as the newest release ([updates.md](updates.md)).

Still untested: an update between two published releases on a real
installation (see [updates.md](updates.md#verification-status)); the
*Update continuity* workflow, which needs an approved
`production-release` deployment, last passed on `v0.8.0`
([run 44439016869](https://github.com/knittingcode/deckpilot/actions/runs/44439016869)).
