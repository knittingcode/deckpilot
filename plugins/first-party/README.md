# First-party plugins

DeckPilot's own plugins (`deckpilot.*`), shipped **inside the installers**
as app components (`docs/marketplace/module-migration.md` §4). Their
sources live in `knittingcode/deckpilot-plugins` (`official/<name>`),
which builds, packages, signs and releases them; the application's release
build takes those signed releases (`artifacts.json`), verifies them with
the pinned publisher keys and bundles them. Only the bundling, the locks,
the releases' contracts and the test fixtures are here.

Experimental, like all of the plugin marketplace. The plugins of
`bundled.json` are bundled. The `migration`-class ones are the only
implementation of the former built-in `github`, `gitlab`, `jira`, `git`,
`docker`, `workspace` and `projects` modules (removed in WP-C5 and WP-C6):
their legacy action ids are unavailable with the reason until the plugin
serves. Among them `deckpilot.github` (class `migration`,
[README](https://github.com/knittingcode/deckpilot-plugins/blob/main/official/github/README.md)), to which a plugin-enabled agent
routes the legacy `github.*` action types once a computer's migration is
cut over
(`docs/marketplace/module-migration.md` §6 and §9, P9),
`deckpilot.gitlab` (class `migration`, [README](https://github.com/knittingcode/deckpilot-plugins/blob/main/official/gitlab/README.md))
and `deckpilot.jira` (class `migration`, [README](https://github.com/knittingcode/deckpilot-plugins/blob/main/official/jira/README.md)),
routed the same way through the alias blocks `gitlab.*` and `jira.*`, for
GitLab.com or the server the user had entered and allows (P11), and
`deckpilot.notifications` (class `default`, the first of the default set,
[README](https://github.com/knittingcode/deckpilot-plugins/blob/main/official/notifications/README.md)), seeded on every
computer and routed through the alias block `notifications.*` (P10), and
`deckpilot.workflows` (class `default`), which owns the Workflows screens.
Git, Docker, Workspace and Projects (plugin API 1.9) are routed since
WP-C1. The published release
pipeline does not package plugins at all (see "Packaging" below).

## Layout

| Path | What |
| --- | --- |
| `bundled.json` | The plugins a release bundles: taken from a signed release artifact, `{"id": "deckpilot.<name>", "version": "X.Y.Z", "class": "default" \| "migration", "source": "artifact"}` (see "Plugins from release artifacts"), or built here from source, `{"path": "<dir>", "class": ...}` (only the test fixtures are); never both |
| `released-pins.json` | The pins of the published releases, per platform: the id, version and the size and sha256 of every file of each bundled plugin (see "Versions") |
| `artifacts.json` | The signed release artifacts from `knittingcode/deckpilot-plugins` a build bundles (`{"id", "version", "url", "sha256", "size", "keyIds"}` each), and the releases no build may use ([publisher-signature.md](../../docs/marketplace/publisher-signature.md)). All eleven bundled plugins come from here |
| `artifacts.sh` | The release-artifact half of `build.sh` (sourced by it): fetch, check, verify and unpack each artifact entry |
| `contracts/` | `deckpilot.<name>/`: every file the locked release of each bundled plugin ships but its module (`manifest.json`, `LICENSE`, `assets/`, `locales/`), byte for byte, for the tests that need them at compile time: the module contracts (`crates/deckpilot-modules/tests/contracts.rs`), the reviewed privileged policy and the publisher tests. The agent's end-to-end tests (`apps/agent/tests/support/official.rs`) and the *Plugins in the agent* dry run check them against the verified release; a new release updates its contract in the same pull request as its `artifacts.json` entry. `deckpilot.scripts/vendored-c.json` is not a release file: it is the review record of the C code its module links, which the plugin repository's `check-official.py` compares its `Cargo.lock` with, and the comparisons with the release leave it out |
| `test-build.sh` | Tests of `build.sh`'s artifact path with throwaway keys made in the test (*Plugins in the agent* workflow) |
| `support/` | `deckpilot-first-party-support`: a library the plugins for a user-entered server (`gitlab`, `jira`, `github` for GitHub Enterprise Server) share (URLs without a URL parser, the time limit counted with `Date` headers, text helpers). `knittingcode/deckpilot-plugins` depends on it at its pinned DeckPilot commit; never bundled by itself |
| `build.sh` | Stages the listed release artifacts after verifying them (and builds the listed source plugins, the test fixtures, to wasm: `wasm32-unknown-unknown`, `guest` profile, reproducible on one platform), and pins them all |
| `test-fixtures/` | **Test fixtures, never shipped**: `example-default` (`deckpilot.example-default`, class `default`, one action, one low-tier permission), `legacy-fixture` (`deckpilot.legacy-fixture`, class `migration`: the replacement of the agent's fixture legacy module in the module migration tests, with a low-, a medium- and a high-tier permission) and their own `bundled.json`, used only with `build.sh --test-fixtures`; `projects-open` (a stand-in for `deckpilot.projects` 0.3.0 that calls plugin API 1.13's `repository.open`; not in any `bundled.json`, staged only by `apps/agent/tests/projects_acceptance.rs`); `scripts-bridge` (a stand-in for `deckpilot.scripts` 0.1.0 without QuickJS that sends a script's plugin API 1.14 bridge requests verbatim, staged with the files the privileged policy reviewed for 0.1.0, its contract; not in any `bundled.json` and with no manifest of its own, staged only by `apps/agent/tests/plugins_scripts.rs`) |

The plugins' own tests, the differences from the built-ins they replaced
(each plugin's README) and their sources are in
[`official/`](https://github.com/knittingcode/deckpilot-plugins/tree/main/official)
of `knittingcode/deckpilot-plugins`; here the agent tests them as bundled
(`apps/agent/tests/plugins_<name>.rs`, `plugins_cutover*.rs`,
`core_without_plugins.rs`).

## What the build produces

```sh
plugins/first-party/build.sh --out target/bundled-plugins            # the release set
plugins/first-party/build.sh --out target/bundle --test-fixtures     # tests, dry runs
# with release artifacts listed: pre-download, then build without network
plugins/first-party/build.sh --fetch-only --artifacts-dir target/plugin-artifacts
plugins/first-party/build.sh --out target/bundled-plugins --artifacts-dir target/plugin-artifacts --offline
```

All options (`build.sh --help`): `--out DIR`, `--test-fixtures`,
`--target-dir DIR` (Cargo's, and where downloads and the registry tool go
by default), `--artifacts-dir DIR` (the artifact cache), `--offline` (never
download), `--fetch-only` (download and check size and sha256, then stop),
`--registry-tool FILE` (a `deckpilot-registry` binary; otherwise built
with `cargo build -p deckpilot-plugin-registry --features publish` when an
artifact is listed), `--app-version V`, `--plugin-api MAJOR.MINOR` and
`--platform macos|linux|windows` (the host the artifact is checked for;
defaults: the workspace version, 1.15 (the agent's `PLUGIN_API`), this platform). Tests only:
`--test-only-publisher-keys FILE` with `DECKPILOT_TEST_ONLY_PUBLISHER_KEYS=1`
(see below). Besides `<out>/bundled/`, an artifact build writes
`<out>/artifacts-audit.jsonl`, one `release verify` record per artifact,
which is not shipped.

```text
<out>/bundled/
  pins.json                              id, version, class, size and sha256 of every file
  deckpilot.<name>/manifest.json
  deckpilot.<name>/plugin.wasm
  deckpilot.<name>/LICENSE
  deckpilot.<name>/assets/icon-128.png   the icons and visual assets (PNG, JPEG) the manifest names
  deckpilot.<name>/locales/<tag>.json    the translations the manifest declares
```

Never a `.dpplugin`, never an archive of its own, never a signature: a
bundled plugin is trusted by the **pins compiled into the agent**
(option B of §4.4), plus the app bundle's code seal on macOS (option A).

## How the pins are trusted

1. `build.sh` writes `bundled/pins.json`.
2. The agent is compiled with `DECKPILOT_BUNDLED_PINS=<out>/bundled/pins.json`:
   `crates/deckpilot-plugin-bundled/build.rs` copies the file into the
   build and `include_bytes!` embeds it. Without the variable (every build
   today) nothing is pinned and nothing is seeded.
3. `tools/release-pipeline/check-bundled-plugins.sh <out>/bundled <agent>`
   checks the staged files against `pins.json` and `pins.json` against
   the agent's `--print-bundled-pins`.
4. At start-up or unlock the agent seeds the bundled plugins from the
   application's resources (`apps/agent/src/plugins/bundled.rs`), checking
   every file against the compiled pins, never against the `pins.json`
   next to them, and checks the installed copy again at every load.

## Versions

A released version of a bundled plugin never changes. An installation
replaces its installed copy only with a **higher** bundled version
(`apps/agent/src/plugins/bundled.rs`, and for a cut-over migration-class
plugin the migration engine), and checks the installed copy
against the pins compiled into the agent at every load: a plugin rebuilt
with other files under a version an earlier release shipped (a changed
SDK or support crate is enough) is **broken** on every installation
upgraded from that release. So every change to a bundled plugin's files
gets a new version, released from `knittingcode/deckpilot-plugins` (its
`manifest.json`, `Cargo.toml`, `Cargo.lock` and README there) and locked
here (`artifacts.json`, `bundled.json`, `contracts/`): a patch
version for a rebuild or a fix, a minor version for new actions,
settings, permissions or a higher plugin API (0.2.0 of `deckpilot.github`
for GitHub Enterprise).

`released-pins.json` records what each release shipped, per platform
(`macos`, `linux`, `windows`; `build.sh` is reproducible on one platform,
and both macOS apps are built on the same runner). It does not depend on
where the checkout is: Cargo hashes a member outside the workspace root
(`../first-party/...` of `plugins/runtime`) by its absolute path into the
code, so `build.sh` builds in a copy of the workspace rooted at `plugins/`,
and a release's pins recorded on a developer's Mac match the runner's.
Format 1:

```json
{ "releasedPinsVersion": 1,
  "releases": [ { "release": "0.9.0", "platform": "macos", "source": "<where the pins come from>",
                  "plugins": [ { "id": "deckpilot.<name>", "version": "X.Y.Z",
                                 "files": { "<path>": { "sha256": "<hex>", "size": 0 } } } ] } ] }
```

`tools/release-pipeline/check-released-pins.sh <out>/bundled/pins.json`
fails when a built plugin has the id and version of one a release recorded
for this platform, with other files (another file set, size or sha256),
and names the files; a new version, or the same files, pass. It runs in
`check-bundled-plugins.sh` (so in the release and *Packaging* builds and
`deckpilot-dev package`) and in the bundle dry run of the *Plugins in the
agent* workflow, and its cases are in
`tools/release-pipeline/test-bundled-plugins.sh`. Only `macos` has
recorded pins so far (every release since 0.9.0, from the published app
or the release commit); a platform without any passes with a note, and
the macOS checks catch a source change for every platform. The limit
that remains: a same-version rebuild whose files differ only on Linux or
Windows (a platform-specific toolchain or build difference that leaves
the macOS bytes alone) is caught only once that platform's pins are
recorded (`--platform linux`, `--platform windows`, from the published
`.deb` and MSI; [docs/releasing.md](../../docs/releasing.md)).

Release preparation appends the release's pins
([docs/releasing.md](../../docs/releasing.md), "Version management"):

```sh
plugins/first-party/build.sh --out target/bundled-plugins
tools/release-pipeline/check-released-pins.sh --record X.Y.Z target/bundled-plugins/bundled/pins.json \
  --platform macos --source "plugins/first-party/build.sh at the release commit"
```

`--record` runs the same check first, changes nothing when the same pins
are recorded again and refuses other pins for a release and platform
already recorded.


`deckpilot-dev package` with `DECKPILOT_RELEASE_PLUGINS=1` builds the
plugins, the agent with the `plugins` feature and their pins, and the
plugin host from `plugins/runtime`, then bundles with
`apps/desktop/src-tauri/tauri.plugins.conf.json` on top of
`tauri.release.conf.json`: the host as an external binary next to the
agent, `bundled/` as a resource. On macOS the host is signed first with
its one entitlement and copied into `Contents/MacOS` instead
(`tauri.plugins.macos.conf.json`; [docs/releasing.md](../../docs/releasing.md),
"Packaging the plugins"). Without the variable (the default) the
package has neither. The release workflow (`.github/workflows/release.yml`)
and the *Packaging* workflow's package checks build every installer this
way, and `tools/ci/check-packages.sh` requires the host and exactly the
plugins of `bundled.json` in each.

## Plugins from release artifacts

The sources of the official plugins now live in
`knittingcode/deckpilot-plugins` (`official/`), which builds, packages and
releases them, each release `deckpilot.<name>--v<version>` with the package
`deckpilot.<name>-<version>.dpplugin` and two signature files
`<package>.<KEYID>.minisig` by the first-party publisher keys. A
`bundled.json` entry with `"source": "artifact"` makes `build.sh` bundle
that release:

1. the entry of `artifacts.json` with the same id and version is the
   reviewed claim: `url` (exactly the immutable release URL, never
   `latest`), `sha256`, `size`, `keyIds`;
2. the package and one signature file per key id come from
   `--artifacts-dir` or are downloaded from that URL (never with
   `--offline`); nothing is downloaded for source entries;
3. size and sha256 are checked first; then `deckpilot-registry release
   verify` with the **pinned** publisher keys and their threshold,
   `released-pins.json` (no downgrade; the same version only with the same
   files), the lock's `revoked` list, the audit log and `--unpack` into
   `bundled/<id>/`; every listed key must have counted;
4. the pins step pins the unpacked files like a source build's.

Any mismatch refuses the build: tampered bytes, a missing file or
signature, fewer than the threshold of pinned keys, a revoked key or
release, a downgrade, another id or version, a mutable URL. `build.sh`
and the required *Rust* checks
(`crates/deckpilot-plugin-registry/tests/publisher.rs`) also refuse a
plugin that is both a source and an artifact, a lock and `bundled.json`
that disagree on an id or version, and an artifact entry for a plugin with
plugin API 1.9's privileged kinds (Docker, Git, Projects, Workflows,
Workspace) at any version but exactly the one the reviewed privileged
policy lists (the gate is open for exactly that policy since 2026-11-21);
`artifacts.sh` then requires `release verify`'s `privileged: reviewed: …`
line. Details:
[publisher-signature.md](../../docs/marketplace/publisher-signature.md#wave-b-consuming-an-artifact).

**Tests** (`test-build.sh`) use throwaway keys generated in the test,
passed with `--test-only-publisher-keys`, which needs
`DECKPILOT_TEST_ONLY_PUBLISHER_KEYS=1` and marks the bundle
`NOT-FOR-RELEASE` (refused by `check-bundled-plugins.sh`). A release build
never passes it. Run locally:

```sh
cargo build --locked -p deckpilot-plugin-registry --features publish --bin deckpilot-registry
plugins/first-party/test-build.sh target/first-party-artifacts-test target/debug/deckpilot-registry
```

### The switch (2026-11-21)

On 2026-11-21 all nine plugins bundled at the time switched to their signed
releases (`bundled.json` lists each with `"source": "artifact"`,
`artifacts.json` locks each with both production key ids,
`BDCDC80985EB60B5` and `8C3C4E42700FA702`). The table records the versions
of that switch, not the current ones: the eleven plugins bundled today and
their versions are in `bundled.json` and in the security-rebuild table
below.

| Plugin | Version at the switch (source build it replaced) | Class | Privileged |
| --- | --- | --- | --- |
| `deckpilot.docker` | 0.1.1 (0.1.0) | `migration` | reviewed policy |
| `deckpilot.git` | 0.1.1 (0.1.0) | `migration` | reviewed policy |
| `deckpilot.github` | 0.2.1 (0.2.0) | `migration` | none |
| `deckpilot.gitlab` | 0.1.2 (0.1.1) | `migration` | none |
| `deckpilot.jira` | 0.1.2 (0.1.1) | `migration` | none |
| `deckpilot.notifications` | 0.1.2 (0.1.1) | `default` | none |
| `deckpilot.projects` | 0.1.1 (0.1.0) | `migration` | reviewed policy |
| `deckpilot.workflows` | 0.1.1 (0.1.0) | `default` | reviewed policy |
| `deckpilot.workspace` | 0.1.1 (0.1.0) | `migration` | reviewed policy |

Each release was rebuilt from its tag (`deckpilot.<name>--v<version>`, all
at deckpilot-plugins `f86ea926`) with `tools/official.sh fresh-build` on
Linux x86-64, the release runners' platform, and the package matched the
published asset byte for byte (sha256 and size). A build on macOS gives
the same files but `plugin.wasm` (the host platform changes the module, as
`released-pins.json` records per platform); the package's sha256 and size
are those of the published Linux build, which is what `artifacts.json`
locks.

Later releases joined the same way: Projects 0.2.0 and 0.3.0 (#580, #587)
and **`deckpilot.scripts` 0.1.0** (plugin API 1.14, class `default`,
privileged by the reviewed policy): tag `deckpilot.scripts--v0.1.0` at
deckpilot-plugins `d472d052`, package sha256
`472fe354c1bbcc3933a93a012ab27fbc91c9cc857c442863d3b9568055b7cbdc` (480,093
bytes), `plugin.wasm` sha256
`2f64e9d570c50997ea463a089d70b93f29cec243912fb68d6f730ed0dffba7e1`; the
two independent builds of its release workflow and of the plugin
repository's CI at that commit gave the same module and package. Seeded
on every computer, disabled until the user consents to its high-tier
`scripts` permission. Then **`deckpilot.key-effects` 0.1.0** (plugin API
1.15, class `default`, not privileged): tag `deckpilot.key-effects--v0.1.0`
at deckpilot-plugins `ff154996`, package sha256
`a9e27ce1df475afc4310d225ff96f45ffc4c9bdba4e17dd1bf30960dc7c205e7` (101,746
bytes), `plugin.wasm` sha256
`b0b63ceba3583f0e826df5fc258833b9b0fcad27c989b8c248561adf770fbe24`, signed
by both pinned publisher keys. Seeded on every computer, disabled until the
user consents to its medium-tier `keyEffects` permission (scope `layout`).

Then the **dependency-only security rebuild of all eleven**
(knittingcode/deckpilot-plugins#129: `serde_json` 1.0.157 for
RUSTSEC-2026-0649, -0650 and -0659, `serde` 1.0.230 for the yanked
1.0.229). Same ids, classes, permissions and contract files but the
`version` line; each new version replaces the bundled one (tag
`deckpilot.<name>--v<version>`). The package and module values are those
of the two independent builds A and B of that change's CI, which were
byte-identical. The eleven releases were published on 2026-12-17 (tags
at deckpilot-plugins `94d8ea8b`), and each published package matched
these values byte for byte (sha256 and size) before the lock was merged
(#738). The privileged six are admitted by their reviewed policy
entries; their reviewed files (`publisher/reviewed/<id>-<version>/` in
the registry crate) became their contracts.

| Plugin | Version | Package sha256 | Size (bytes) | `plugin.wasm` sha256 | Privileged |
| --- | --- | --- | --- | --- | --- |
| `deckpilot.docker` | 0.1.2 | `2d6875fb24d97005360953f16aaea5a45fd2cc49ae576a5343b76378750f632f` | 137,657 | `312c24e9ca93c9325b588cf8fc900bc9e8e71752fd2d590ef6007091817006e2` | reviewed policy |
| `deckpilot.git` | 0.1.2 | `125749d9c04a29f33388511baf96d2517d75fdc7f9cdf9a0cb76de044f8cdacf` | 127,179 | `9a92305ff4db219d4c9ecd71d77af33542856dda4bbeffa4902122da4d76ea52` | reviewed policy |
| `deckpilot.github` | 0.2.2 | `f9eacce922d5d048116f16ec9220881d93d34bd9c5e73d18bc8deaf7bb9f194c` | 121,242 | `dc067b4af60ed36fb8a31036b2ac46c3e4a922a2adf35952b564f7aba6912347` | none |
| `deckpilot.gitlab` | 0.1.3 | `4929c324184aa497488beb4778b586caff866911b9c049e5bdde87ca4a815745` | 126,268 | `35af0c93561ff0560e83966364f2f4b007422e9362d535ff6271e791633b467e` | none |
| `deckpilot.jira` | 0.1.3 | `1f2baff8de3dcb9272a35fcbd2959f98e1aea74679ef8a83d98b0dff5ae00b85` | 117,603 | `0fffbd324ef998d6469717d760973de328b8e180952130401dd2d4423f1ab572` | none |
| `deckpilot.key-effects` | 0.1.1 | `c0fa8f6d386e7c1df445b440edebdf1b77cd3555fde4be46d7a8771ee1f10f01` | 101,719 | `060e35ee78b9a12a3892d7754352844ebb5637caf8d0f871725e8b641944808a` | none |
| `deckpilot.notifications` | 0.1.3 | `b85bdff5598ade3419f6cd52c2f450e780869e4af921835576ca13bdfc9c8f5f` | 94,113 | `12320cb950dcc09facbc1f6abfa7f89565e54955683497fd8dbe3304a1dbb220` | none |
| `deckpilot.projects` | 0.3.1 | `2fa9d7ba8aa20e96ebf391fe523d4274c107b3f41cbf6675ed2c75633d082662` | 120,266 | `204c96ca23c4cd85fc4e3b1f5de1048a1912c676722672549b382a55d85bb612` | reviewed policy |
| `deckpilot.scripts` | 0.1.1 | `aca8f355c9de345a622d069256ce4ca14913e4eca6af1277724b2449ffa366b1` | 481,017 | `3f071c3a256afba73e77fd8d8e154c52085462534aa271df13bbdf942dd1408d` | reviewed policy |
| `deckpilot.workflows` | 0.1.2 | `cf5222a0ddcd23161de2d5c0cf41066b7f2310cf9c1d27516cad4970f79bd1c5` | 80,743 | `1154f7bbe56d6da13b33d864115ad37e7b4d9b8e85d2edab845d82eeccae24a2` | reviewed policy |
| `deckpilot.workspace` | 0.1.2 | `06306818bc61bee99b673b00b8c26a050b5a3ddcdab201c171ef4e581d762994` | 112,140 | `b024e307c336f27f031bf50629a9c8c592432dd38cdff997ccbc438957bc8ecf` | reviewed policy |

The agent tests run these files too (`apps/agent/tests/support/official.rs`:
`build.sh` verifies and unpacks them, CI stages them once per job in
`DECKPILOT_E2E_OFFICIAL_PLUGINS`), and the upgrade from the copies v0.10.0
and v0.11.0 built from source is tested for a migration-class plugin
(`plugins_cutover.rs`, `plugins_cutover_git.rs`: a cut-over copy moves to
the released version with the user's settings, credentials, grants and
keys, and never backwards) and a default-class one
(`plugins_notifications.rs`).

At the application release, record the bundle's pins in
`released-pins.json` as usual (`check-released-pins.sh --record`, per
platform): the artifacts' versions and files become the floor.

The sources here (`plugins/first-party/<name>/`, their workspace members
and `Cargo.lock` entries) were removed afterwards, with the tests and CI
that built them; the files each release ships but its module stayed as its
contract (`contracts/`).
