#!/usr/bin/env bash
# Tests of the two-stage publication without GitHub: releases are kept by
# gh-stub.sh and served to "users" by curl-stub.sh, in <work dir>. Covers
# draft creation and tag reuse, the signing record (failed signing and
# notarization), required assets and channel isolation, the publication
# gate, publication as pre-release or (latest) stable, everything that
# must keep a draft unpublished, idempotent re-runs and recovery, and the
# release separation: nothing but application assets, never a plugin
# package or registry metadata, in the release or its manifest.
#
#   tools/release-pipeline/test-publication.sh [<work dir>]
#
# Needs bash and jq; no git, cargo or network (signature verification is stubbed
# here; it is tested by tools/ci/test-latest-json.sh and deckpilot-dev).
# ok and bad never fail, so `check && ok || bad` is an if-then-else here.
# shellcheck disable=SC2015
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="${1:-$(mktemp -d "${TMPDIR:-/tmp}/release-publication-test.XXXXXX")}"
mkdir -p "$work"
work="$(cd "$work" && pwd)"
passed=0 failures=0
ok() {
  echo "ok   $*"
  passed=$((passed + 1))
}
bad() {
  echo "FAIL $*"
  failures=$((failures + 1))
}
unset GITHUB_OUTPUT GITHUB_REPOSITORY GH_TOKEN GITHUB_TOKEN
export GH="$here/gh-stub.sh" CURL="$here/curl-stub.sh" REPOSITORY=example/DeckPilot
export VERIFY_RELEASE=true
# The release URLs installations use: the pinned prefix of common.sh, not
# the REPOSITORY above (which only addresses the API).
base="https://github.com/knittingcode/DeckPilot/releases"
sha_a=$(printf 'a%.0s' {1..40})
sha_b=$(printf 'b%.0s' {1..40})
sha256() { if command -v sha256sum > /dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

# fresh: an empty GitHub.
fresh() {
  export STUB_DIR="$work/stub"
  rm -rf "$STUB_DIR" && mkdir -p "$STUB_DIR/tags" "$STUB_DIR/environments"
}

# run <log> <command...>: run quietly, keeping the output.
run() {
  local log="$1"
  shift
  "$@" > "$work/$log" 2>&1
}

# expect_failure <what> <expected message> <command...>
expect_failure() {
  local what="$1" message="$2"
  shift 2
  if run fail.log "$@"; then
    bad "$what: succeeded"
  elif grep -q -F -- "$message" "$work/fail.log"; then
    ok "$what"
  else
    bad "$what: unexpected: $(tail -n 3 "$work/fail.log")"
  fi
}

# release <tag>: the stub's release JSON of <tag>.
release() { jq -s --arg t "$1" '.[] | select(.tag_name == $t)' "$STUB_DIR"/releases/*.json; }

# env_for <version>: the tag gate's outputs for <version>.
env_for() {
  export VERSION="$1" SHA="${2:-$sha_a}"
  # The facts of the tagged commit, as export-facts writes them for VERSION.
  export FACTS="$work/facts.json"
  jq --arg v "$VERSION" '.version = $v' "$here/../../docs/generated/facts.json" > "$FACTS"
  if [[ "$VERSION" == *-* ]]; then
    export CHANNEL=prerelease PRERELEASE=true MANIFEST=prerelease.json
  else
    export CHANNEL=stable PRERELEASE=false MANIFEST=latest.json
  fi
}

# signing <dir> [<target>=<codesign>/<notarized>...]: signing records of
# the four builds, macOS signed and notarized unless overridden.
signing() {
  local dir="$1"
  shift
  rm -rf "$dir" && mkdir -p "$dir"
  local spec target codesign notarized
  for spec in aarch64-apple-darwin=developer-id/true x86_64-apple-darwin=developer-id/true \
    x86_64-pc-windows-msvc=unsigned/null x86_64-unknown-linux-gnu=unsigned/null "$@"; do
    target="${spec%%=*}" codesign="${spec#*=}"
    notarized="${codesign#*/}" codesign="${codesign%/*}"
    if [ "$codesign" = missing ]; then
      rm -f "$dir/$target.json"
      continue
    fi
    jq -n --arg t "$target" --arg c "$codesign" --argjson n "$notarized" \
      '{target: $t, codesign: $c, notarized: $n}' > "$dir/$target.json"
  done
}

# distribution <dir> [<target>=<channel>[/<format>[/<version>]]...]: the
# distribution records of the four builds (release.yml, "Embedded
# distribution record"), channel github without a compiled format unless
# overridden; `missing` drops one.
distribution() {
  local dir="$1"
  shift
  rm -rf "$dir" && mkdir -p "$dir"
  local spec target channel format version
  for spec in aarch64-apple-darwin=github x86_64-apple-darwin=github \
    x86_64-pc-windows-msvc=github x86_64-unknown-linux-gnu=github "$@"; do
    target="${spec%%=*}" channel="${spec#*=}"
    IFS=/ read -r channel format version <<< "$channel"
    if [ "$channel" = missing ]; then
      rm -f "$dir/$target.json"
      continue
    fi
    jq -n --arg t "$target" --arg c "$channel" --arg f "${format-}" --arg v "${version:-$VERSION}" \
      '{target: $t, distribution_channel: $c, package_format: $f, application_version: $v}' > "$dir/$target.json"
  done
}

# release_files <dir> <version>: the installers and updater files of a
# release of <version>, as the builds attach them to the draft.
release_files() {
  local dir="$1" v="$2"
  local names=(
    "DeckPilot_${v}_aarch64.dmg" "DeckPilot_${v}_x64.dmg"
    DeckPilot_aarch64.app.tar.gz DeckPilot_aarch64.app.tar.gz.sig
    DeckPilot_x64.app.tar.gz DeckPilot_x64.app.tar.gz.sig
    "DeckPilot_${v}_amd64.AppImage" "DeckPilot_${v}_amd64.AppImage.sig"
    "DeckPilot_${v}_amd64.deb" "DeckPilot_${v}_amd64.deb.sig"
    "DeckPilot_${v}_x64_en-US.msi" "DeckPilot_${v}_x64_en-US.msi.sig"
    "DeckPilot_${v}_x64-setup.exe" "DeckPilot_${v}_x64-setup.exe.sig"
  )
  [[ "$v" == *-* ]] || names+=("DeckPilot-${v}-1.x86_64.rpm" "DeckPilot-${v}-1.x86_64.rpm.sig")
  mkdir -p "$dir"
  local name
  for name in "${names[@]}"; do printf 'content of %s\n' "$name" > "$dir/$name"; done
}

# draft <tag>: stage A as the workflow runs it, against the stub: the draft,
# its assets, the manifest, the signing record and SHA256SUMS.
draft() {
  local tag="$1" v="${1#v}"
  echo "$SHA" > "$STUB_DIR/tags/$tag"
  printf '### Added\n\n- Things.\n' > "$work/notes.md"
  NOTES_FILE="$work/notes.md" "$here/create-draft.sh" "$tag" > "$work/draft.out"
  local id
  id=$(sed -n 's/^release_id=//p' "$work/draft.out")
  local assets="$STUB_DIR/assets/$id"
  release_files "$assets" "$v"
  # The manifest as the workflow assembles it (tools/ci/assemble-latest-json.sh).
  jq -n --arg v "$v" --argjson rpm "$([ "$PRERELEASE" = true ] && echo false || echo true)" '
    def update(name): {signature: "s", asset: name};
    {platforms: ({
      "darwin-aarch64": update("DeckPilot_aarch64.app.tar.gz"),
      "darwin-aarch64-app": update("DeckPilot_aarch64.app.tar.gz"),
      "darwin-x86_64": update("DeckPilot_x64.app.tar.gz"),
      "darwin-x86_64-app": update("DeckPilot_x64.app.tar.gz"),
      "linux-x86_64": update("DeckPilot_" + $v + "_amd64.AppImage"),
      "linux-x86_64-appimage": update("DeckPilot_" + $v + "_amd64.AppImage"),
      "linux-x86_64-deb": update("DeckPilot_" + $v + "_amd64.deb"),
      "windows-x86_64": update("DeckPilot_" + $v + "_x64_en-US.msi"),
      "windows-x86_64-msi": update("DeckPilot_" + $v + "_x64_en-US.msi"),
      "windows-x86_64-nsis": update("DeckPilot_" + $v + "_x64-setup.exe")}
      + if $rpm then {"linux-x86_64-rpm": update("DeckPilot-" + $v + "-1.x86_64.rpm")} else {} end)}' \
    > "$work/fragment.json"
  rm -rf "$work/fragments" && mkdir -p "$work/fragments" && mv "$work/fragment.json" "$work/fragments/"
  (cd "$assets" && ls -1) > "$work/draft-assets.txt"
  TAG="$tag" NOTES_FILE="$work/notes.md" ASSETS_FILE="$work/draft-assets.txt" \
    "$here/../ci/assemble-latest-json.sh" "$work/fragments" "$assets/$MANIFEST" > /dev/null
  signing "$work/signing"
  distribution "$work/distribution"
  TAG="$tag" NOTES_FILE="$work/notes.md" MACOS_SIGNING=true ASSETS_DIR="$assets" DISTRIBUTION_DIR="$work/distribution" \
    "$here/release-meta.sh" "$work/signing" "$assets/release-meta.json" "$work/body.md" > /dev/null
  "$GH" api -X PATCH "repos/${REPOSITORY:-$GITHUB_REPOSITORY}/releases/$id" -f tag_name="$tag" -F body=@"$work/body.md" > /dev/null
  (cd "$assets" && sha256 -- * > "$work/SHA256SUMS" && mv "$work/SHA256SUMS" SHA256SUMS)
  echo "$id"
}

publish() { WORK="$work/publish" "$here/publish.sh" "$1"; }

echo "== draft creation and tag reuse"
fresh
env_for 0.6.0-alpha.1
printf 'notes\n' > "$work/notes.md"
run create.log env NOTES_FILE="$work/notes.md" "$here/create-draft.sh" v0.6.0-alpha.1 \
  && grep -q "^state=new" "$work/create.log" && ok "a new tag gets a draft" || bad "new draft: $(cat "$work/create.log")"
[ "$(release v0.6.0-alpha.1 | jq -r '[.draft, .prerelease, .target_commitish] | join(" ")')" = "true true $sha_a" ] \
  && ok "the draft is a pre-release of the tagged commit" || bad "draft fields: $(release v0.6.0-alpha.1)"
run create.log env NOTES_FILE="$work/notes.md" "$here/create-draft.sh" v0.6.0-alpha.1 \
  && grep -q "^state=draft" "$work/create.log" && ok "a re-run reuses the draft of the same commit" || bad "re-run: $(cat "$work/create.log")"
expect_failure "a moved tag (draft of another commit)" "the tag was moved or reused" \
  env SHA="$sha_b" NOTES_FILE="$work/notes.md" "$here/create-draft.sh" v0.6.0-alpha.1
"$GH" api -X POST "repos/$REPOSITORY/releases" -f tag_name=v0.6.0-alpha.1 -F draft=true > /dev/null
expect_failure "two drafts for one tag" "2 releases exist" env NOTES_FILE="$work/notes.md" "$here/create-draft.sh" v0.6.0-alpha.1
fresh
"$GH" api -X POST "repos/$REPOSITORY/releases" -f tag_name=v0.6.0-alpha.1 -f target_commitish="$sha_a" -F draft=false > /dev/null
expect_failure "a published release is never rebuilt" "already published" \
  env NOTES_FILE="$work/notes.md" "$here/create-draft.sh" v0.6.0-alpha.1
expect_failure "a malformed tag" "is not a release tag" env NOTES_FILE="$work/notes.md" "$here/create-draft.sh" v0.6.0-1
: > "$work/empty.md"
expect_failure "empty release notes" "release notes are empty" env NOTES_FILE="$work/empty.md" "$here/create-draft.sh" v0.6.0-alpha.2

echo "== signing record"
env_for 0.6.0
rm -rf "$work/files" && release_files "$work/files" 0.6.0
distribution "$work/distribution"
meta() {
  TAG=v0.6.0 NOTES_FILE="$work/notes.md" ASSETS_DIR="$work/files" DISTRIBUTION_DIR="$work/distribution" \
    "$here/release-meta.sh" "$work/signing" "$work/meta.json" "$work/body.md"
}
signing "$work/signing"
if MACOS_SIGNING=true run meta.log meta; then
  ok "signed and notarized macOS builds are recorded"
  grep -q -F "| x86_64-pc-windows-msvc | **unsigned** | n/a |" "$work/body.md" \
    && ok "unsigned Windows installers are recorded as unsigned in the notes" || bad "notes: $(cat "$work/body.md")"
  [ "$(jq -r '.platforms["x86_64-unknown-linux-gnu"].codesign, .commit, .manifest' "$work/meta.json" | tr '\n' ' ')" = "unsigned $sha_a latest.json " ] \
    && ok "release-meta.json records commit, manifest and signatures" || bad "meta: $(cat "$work/meta.json")"
  jq -e --slurpfile facts "$FACTS" '.facts == $facts[0] and .facts.version == "0.6.0" and (.facts | keys | index("artifacts") | not)' "$work/meta.json" > /dev/null \
    && ok "release-meta.json carries the facts of the tagged commit" || bad "facts: $(jq -c '.facts | keys' "$work/meta.json")"
else
  bad "signing record: $(cat "$work/meta.log")"
fi
jq '.version = "0.5.9"' "$FACTS" > "$work/facts-other.json"
MACOS_SIGNING=true FACTS="$work/facts-other.json" expect_failure "facts of another version" "describes 0.5.9, not 0.6.0" meta
MACOS_SIGNING=true FACTS="$work/no-facts.json" expect_failure "a release without facts" "no facts file" meta
signing "$work/signing" aarch64-apple-darwin=unsigned/false
MACOS_SIGNING=true expect_failure "failed signing" "aarch64-apple-darwin: signing failed" meta
signing "$work/signing" x86_64-apple-darwin=developer-id/false
MACOS_SIGNING=true expect_failure "failed notarization" "x86_64-apple-darwin: notarization failed" meta
signing "$work/signing" x86_64-pc-windows-msvc=missing/null
MACOS_SIGNING=true expect_failure "a build without a signing record" "x86_64-pc-windows-msvc: 0 signing records" meta
signing "$work/signing" x86_64-unknown-linux-gnu=authenticode/null
MACOS_SIGNING=true expect_failure "a signature that cannot exist is not claimed" "Linux packages carry no code signature" meta
signing "$work/signing" aarch64-apple-darwin=unsigned/false x86_64-apple-darwin=unsigned/false
MACOS_SIGNING=false run meta.log meta && grep -q -F "| aarch64-apple-darwin | **unsigned** | no |" "$work/body.md" \
  && ok "deliberately unsigned macOS builds are recorded as unsigned" || bad "unsigned macOS: $(cat "$work/meta.log")"
signing "$work/signing"
MACOS_SIGNING=false expect_failure "signed builds without configured signing" "signing was not configured" meta

echo "== release-meta.json artifacts (packaging matrix, distribution records)"
signing "$work/signing"
if MACOS_SIGNING=true run meta.log meta; then
  [ "$(jq -r 'keys_unsorted | join(" ")' "$work/meta.json")" = "tag version channel commit manifest updater_signature platforms artifacts facts" ] \
    && ok "artifacts, then facts, are added after the existing fields" || bad "fields: $(jq -c 'keys_unsorted' "$work/meta.json")"
  [ "$(jq -r '[.artifacts[].name] | join(" ")' "$work/meta.json")" = "DeckPilot_0.6.0_aarch64.dmg DeckPilot_aarch64.app.tar.gz DeckPilot_0.6.0_x64.dmg DeckPilot_x64.app.tar.gz DeckPilot_0.6.0_x64_en-US.msi DeckPilot_0.6.0_x64-setup.exe DeckPilot_0.6.0_amd64.deb DeckPilot_0.6.0_amd64.AppImage DeckPilot-0.6.0-1.x86_64.rpm" ] \
    && ok "a stable release lists every installer and updater file once, in matrix order" || bad "artifacts: $(jq -c '[.artifacts[].name]' "$work/meta.json")"
  [ "$(jq -c '.artifacts[] | select(.name == "DeckPilot_aarch64.app.tar.gz") | del(.sha256, .size)' "$work/meta.json")" \
    = '{"name":"DeckPilot_aarch64.app.tar.gz","matrix_id":"github-macos-arm64","target":"aarch64-apple-darwin","platform":"macos","arch":"aarch64","package_format":"app","distribution_channel":"github","update_provider":"github_release","signature":"DeckPilot_aarch64.app.tar.gz.sig"}' ] \
    && ok "an artifact has its target, platform, arch, format, channel, provider and signature" || bad "artifact: $(jq -c '.artifacts[1]' "$work/meta.json")"
  [ "$(jq -r '.artifacts[] | select(.name | endswith(".dmg")) | .signature' "$work/meta.json" | sort -u)" = null ] \
    && ok "disk images have no updater signature" || bad "dmg signatures: $(jq -c '[.artifacts[].signature]' "$work/meta.json")"
  (cd "$work/files" && sha256 -- *) | awk '{ print $2 " " $1 }' | sort > "$work/sums.txt"
  jq -r '.artifacts[] | "\(.name) \(.sha256)"' "$work/meta.json" | sort > "$work/listed.txt"
  [ -z "$(comm -23 "$work/listed.txt" "$work/sums.txt")" ] && ok "every artifact's SHA-256 is its file's" || bad "SHA-256: $(comm -23 "$work/listed.txt" "$work/sums.txt")"
  size=$(wc -c < "$work/files/DeckPilot_0.6.0_amd64.deb" | tr -d ' ')
  [ "$(jq -r '.artifacts[] | select(.name == "DeckPilot_0.6.0_amd64.deb") | .size' "$work/meta.json")" = "$size" ] \
    && ok "every artifact has its size" || bad "size: $(jq -c '.artifacts[]' "$work/meta.json")"
else
  bad "artifacts: $(cat "$work/meta.log")"
fi
# The published release-meta.json of v0.6.0-alpha.3 and its release notes'
# signing section, generated again from the same inputs: identical but
# for the added artifacts.
env_for 0.6.0-alpha.3 b0b23de9bd1183352cffc059a373d0ba3f550841
rm -rf "$work/files-alpha3" && release_files "$work/files-alpha3" 0.6.0-alpha.3
distribution "$work/distribution"
signing "$work/signing"
if TAG=v0.6.0-alpha.3 NOTES_FILE="$work/notes.md" ASSETS_DIR="$work/files-alpha3" DISTRIBUTION_DIR="$work/distribution" \
  MACOS_SIGNING=true run meta.log "$here/release-meta.sh" "$work/signing" "$work/meta.json" "$work/body.md"; then
  jq 'del(.artifacts, .facts)' "$work/meta.json" > "$work/meta-without-artifacts.json"
  cmp -s "$work/meta-without-artifacts.json" "$here/fixtures/release-meta/v0.6.0-alpha.3.json" \
    && ok "without artifacts, release-meta.json is the published one of v0.6.0-alpha.3, byte for byte" \
    || bad "release-meta.json changed: $(diff "$here/fixtures/release-meta/v0.6.0-alpha.3.json" "$work/meta-without-artifacts.json")"
  sed -n '/^## Code signing$/,$p' "$work/body.md" > "$work/code-signing.md"
  cmp -s "$work/code-signing.md" "$here/fixtures/release-meta/v0.6.0-alpha.3-code-signing.md" \
    && ok "the release notes' signing section is the published one of v0.6.0-alpha.3" \
    || bad "notes changed: $(diff "$here/fixtures/release-meta/v0.6.0-alpha.3-code-signing.md" "$work/code-signing.md")"
  [ "$(jq '.artifacts | length' "$work/meta.json")" = 8 ] && ! jq -e '.artifacts[] | select(.package_format == "rpm")' "$work/meta.json" > /dev/null \
    && ok "a pre-release lists no .rpm" || bad "pre-release artifacts: $(jq -c '[.artifacts[].name]' "$work/meta.json")"
else
  bad "v0.6.0-alpha.3: $(cat "$work/meta.log")"
fi
env_for 0.6.0
signing "$work/signing"
export MACOS_SIGNING=true
distribution "$work/distribution" x86_64-unknown-linux-gnu=apt
expect_failure "a build of another distribution channel" "compiled for the distribution channel 'apt'" meta
distribution "$work/distribution" x86_64-pc-windows-msvc=github/msi
expect_failure "a GitHub build with a compiled-in package format" "has the package format 'msi' compiled in" meta
distribution "$work/distribution" aarch64-apple-darwin=github//0.5.9
expect_failure "a build of another version" "records version '0.5.9'" meta
distribution "$work/distribution" x86_64-apple-darwin=missing
expect_failure "a build without a distribution record" "no distribution record of the x86_64-apple-darwin build" meta
distribution "$work/distribution"
rm "$work/files/DeckPilot_0.6.0_amd64.AppImage.sig"
expect_failure "a matrix asset missing from the release" "lists DeckPilot_0.6.0_amd64.AppImage.sig, which the release lacks" meta
release_files "$work/files" 0.6.0
: > "$work/files/DeckPilot_0.6.0_amd64_apt.deb"
expect_failure "a file outside the packaging matrix" "outside the packaging matrix" meta
rm "$work/files/DeckPilot_0.6.0_amd64_apt.deb"
: > "$work/files/latest.json" && : > "$work/files/release-meta.json" && : > "$work/files/SHA256SUMS"
run meta.log meta && ok "the manifest, release-meta.json and SHA256SUMS are not artifacts" || bad "non-artifacts: $(cat "$work/meta.log")"
unset MACOS_SIGNING
expect_failure "release-meta.sh without the draft's files" "ASSETS_DIR" \
  env MACOS_SIGNING=true TAG=v0.6.0 NOTES_FILE="$work/notes.md" DISTRIBUTION_DIR="$work/distribution" \
  "$here/release-meta.sh" "$work/signing" "$work/meta.json" "$work/body.md"

echo "== required assets and channel isolation"
assets_of() { (cd "$STUB_DIR/assets/$1" && ls -1) > "$work/assets.txt"; }
fresh
env_for 0.6.0
id=$(draft v0.6.0)
assets_of "$id"
run assets.log "$here/check-assets.sh" "$work/assets.txt" --final && ok "a complete stable release" || bad "complete: $(cat "$work/assets.log")"
grep -v -x "DeckPilot-0.6.0-1.x86_64.rpm" "$work/assets.txt" > "$work/a.txt"
expect_failure "a stable release without the .rpm" "lacks: DeckPilot-0.6.0-1.x86_64.rpm" "$here/check-assets.sh" "$work/a.txt"
grep -v -x "DeckPilot_0.6.0_x64-setup.exe.sig" "$work/assets.txt" > "$work/a.txt"
expect_failure "a package without its updater signature" "lacks: DeckPilot_0.6.0_x64-setup.exe.sig" "$here/check-assets.sh" "$work/a.txt"
grep -v -x "latest.json" "$work/assets.txt" > "$work/a.txt"
expect_failure "a release without its manifest (incomplete manifest)" "lacks: latest.json" "$here/check-assets.sh" "$work/a.txt"
grep -v -x "SHA256SUMS" "$work/assets.txt" > "$work/a.txt"
expect_failure "a draft without SHA256SUMS" "lacks: SHA256SUMS" "$here/check-assets.sh" "$work/a.txt" --final
{ cat "$work/assets.txt"; echo prerelease.json; } > "$work/a.txt"
expect_failure "a stable release with the pre-release manifest" "contains prerelease.json" "$here/check-assets.sh" "$work/a.txt"
env_for 0.6.0-beta.1
fresh
id=$(draft v0.6.0-beta.1)
assets_of "$id"
run assets.log "$here/check-assets.sh" "$work/assets.txt" --final && ok "a pre-release needs no .rpm" || bad "pre-release: $(cat "$work/assets.log")"
{ cat "$work/assets.txt"; echo latest.json; } > "$work/a.txt"
expect_failure "a pre-release with latest.json" "contains latest.json" "$here/check-assets.sh" "$work/a.txt"

echo "== release separation: application assets only (docs/marketplace/distribution.md)"
# with_asset <name>: the complete pre-release's asset list plus <name>.
with_asset() { { cat "$work/assets.txt"; echo "$1"; } > "$work/a.txt"; }
for name in com.example.clock-1.2.0.dpplugin com.example.clock-1.2.0.dpplugin.sig; do
  with_asset "$name"
  expect_failure "a plugin package as an asset ($name)" "$name, a plugin package" "$here/check-assets.sh" "$work/a.txt" --final
done
for name in roots.json timestamp.json timestamp.json.minisig index-12.json keys-1.json.minisig keyset.json registry-site.tar.gz site-v1.zip; do
  with_asset "$name"
  expect_failure "registry metadata as an asset ($name)" "$name, plugin registry metadata" "$here/check-assets.sh" "$work/a.txt" --final
done
for name in deckpilot-plugin-host deckpilot-plugin-host-x86_64-unknown-linux-gnu notes.txt DeckPilot_0.6.0-beta.1_amd64.rpm DeckPilot-0.6.0-beta.1-1.x86_64.rpm; do
  with_asset "$name"
  expect_failure "an asset outside the application allowlist ($name)" "not application assets: $name" "$here/check-assets.sh" "$work/a.txt" --final
done
# Bundled first-party plugins are app components inside the installers
# (docs/marketplace/module-migration.md section 4.5): never assets, neither
# as packages nor as their unpacked files or pins.
for name in deckpilot.notifications-1.0.0.dpplugin deckpilot.example-default-0.1.0.dpplugin; do
  with_asset "$name"
  expect_failure "a bundled plugin as a package asset ($name)" "$name, a plugin package" "$here/check-assets.sh" "$work/a.txt" --final
done
for name in pins.json bundled.tar.gz bundled-plugins.zip deckpilot.example-default plugin.wasm manifest.json; do
  with_asset "$name"
  expect_failure "a bundled plugin file as an asset ($name)" "not application assets: $name" "$here/check-assets.sh" "$work/a.txt" --final
done
grep -v -x -E 'release-meta.json|SHA256SUMS' "$work/assets.txt" > "$work/a.txt"
run assets.log "$here/check-assets.sh" "$work/a.txt" && ok "before --final, a release without release-meta.json and SHA256SUMS is still complete" \
  || bad "not final: $(cat "$work/assets.log")"

echo "== environment gate (before any secret) and publication gate"
envfile="$STUB_DIR/environments/production-release.json"
# environment <protection rules JSON> [<custom: true|false> <protected: true|false>]
environment() {
  jq -n --argjson rules "$1" --argjson custom "${2:-true}" --argjson protected "${3:-false}" \
    '{name: "production-release", protection_rules: $rules, can_admins_bypass: false,
      deployment_branch_policy: {custom_branch_policies: $custom, protected_branches: $protected}}' > "$envfile"
}
# policies <type:name>...: the environment's deployment policies.
policies() {
  local spec list="[]"
  for spec in "$@"; do
    list=$(jq --arg t "${spec%%:*}" --arg n "${spec#*:}" '. + [{type: $t, name: $n}]' <<< "$list")
  done
  jq -n --argjson p "$list" '{total_count: ($p | length), branch_policies: $p}' > "$STUB_DIR/environments/production-release-policies.json"
}
reviewer='[{"type": "required_reviewers", "reviewers": [{"type": "User", "reviewer": {"login": "maintainer"}}]}]'
fresh
expect_failure "no production-release environment (as before the owner creates it)" "does not exist" "$here/check-environment.sh"
echo '{"name": "release", "protection_rules": [{"type": "required_reviewers", "reviewers": [{"type": "User"}]}]}' > "$STUB_DIR/environments/release.json"
expect_failure "a protected environment of another name does not count" "'production-release' does not exist" "$here/check-environment.sh"
# What GitHub creates when a job first names the environment: no rules.
environment '[]' false false
expect_failure "an auto-created, unprotected environment" "does not restrict deployments" "$here/check-environment.sh" production-release
environment '[{"type": "wait_timer", "wait_timer": 5}]'
policies tag:v*
expect_failure "an environment with only a wait timer" "requires no reviewer" "$here/check-environment.sh" production-release
environment "$reviewer" false false
expect_failure "reviewers, but deployments from any ref" "does not restrict deployments" "$here/check-environment.sh" production-release
environment "$reviewer" false true
expect_failure "reviewers, but deployments from protected branches" "does not restrict deployments" "$here/check-environment.sh" production-release
environment "$reviewer"
policies
expect_failure "custom policies, but none" "from 'nothing'" "$here/check-environment.sh" production-release
policies tag:v* branch:main
expect_failure "tags v* and a branch" "not only tags v*" "$here/check-environment.sh" production-release
policies tag:*
expect_failure "every tag" "not only tags v*" "$here/check-environment.sh" production-release
policies branch:v*
expect_failure "branches named v*" "not only tags v*" "$here/check-environment.sh" production-release
policies tag:v*
run env.log "$here/check-environment.sh" production-release && grep -q "deploys tags v\* only" "$work/env.log" \
  && ok "reviewers and tags v* only" || bad "environment: $(cat "$work/env.log")"
jq '.can_admins_bypass = true' "$envfile" > "$work/e.json" && mv "$work/e.json" "$envfile"
expect_failure "administrators may bypass the environment" "administrators can bypass" "$here/check-environment.sh" production-release
environment "$reviewer"

# Tag authority: no reviewer; creating a protected v* tag authorizes the run.
# tag_ruleset <jq changes to a complete tag ruleset>
tag_ruleset() {
  mkdir -p "$STUB_DIR/rulesets"
  jq -n '{id: 7, name: "Release tag protection", target: "tag", enforcement: "active",
      conditions: {ref_name: {include: ["refs/tags/v*"], exclude: []}},
      rules: [{type: "creation"}, {type: "update"}, {type: "deletion"}, {type: "non_fast_forward"}],
      current_user_can_bypass: "never"} | '"${1:-.}" > "$STUB_DIR/rulesets/7.json"
}
environment '[]'
expect_failure "no reviewer and no tag ruleset" "no tag ruleset protects the creation of v* tags" "$here/check-environment.sh" production-release
tag_ruleset '.rules -= [{type: "creation"}]'
expect_failure "no reviewer, and anyone with write access may create v* tags" "no tag ruleset protects" "$here/check-environment.sh" production-release
tag_ruleset '.enforcement = "evaluate"'
expect_failure "no reviewer, and the tag ruleset only evaluates" "no tag ruleset protects" "$here/check-environment.sh" production-release
expect_failure "before tagging (--maintainer), a ruleset that only evaluates" "no tag ruleset protects" "$here/check-environment.sh" --maintainer production-release
tag_ruleset '.current_user_can_bypass = "always"'
expect_failure "no reviewer, and the workflow could create tags itself" "no tag ruleset protects" "$here/check-environment.sh" production-release
# Before tagging, the maintainer's token is the release identity's, which
# may bypass the ruleset by design (pre-tag.sh).
run env.log "$here/check-environment.sh" --maintainer production-release && grep -q "creating a v\* tag is the authorization" "$work/env.log" \
  && ok "before tagging (--maintainer), the release identity's own bypass is accepted" || bad "--maintainer: $(cat "$work/env.log")"
tag_ruleset '.conditions.ref_name.include = ["refs/tags/release-*"]'
expect_failure "no reviewer, and the ruleset covers other tags" "no tag ruleset protects" "$here/check-environment.sh" production-release
tag_ruleset '.conditions.ref_name.exclude = ["refs/tags/v0.*"]'
expect_failure "no reviewer, and the ruleset excludes some v* tags" "no tag ruleset protects" "$here/check-environment.sh" production-release
tag_ruleset
run env.log "$here/check-environment.sh" production-release && grep -q "creating a v\* tag is the authorization" "$work/env.log" \
  && ok "no reviewer, with protected creation of v* tags" || bad "tag authority: $(cat "$work/env.log")"
policies tag:v* branch:main
expect_failure "tag authority, but deployments from a branch too" "not only tags v*" "$here/check-environment.sh" production-release
policies tag:v*
rm -rf "$STUB_DIR/rulesets"
environment "$reviewer"
rm "$STUB_DIR/environments/production-release-policies.json"
expect_failure "unreadable deployment policies" "cannot be read" "$here/check-environment.sh" production-release

echo "== publication"
# expect_draft <what> <message> <tag>: publication refused, still a draft.
expect_draft() {
  expect_failure "$1" "$2" publish "$3"
  [ "$(release "$3" | jq -r .draft)" = true ] && ok "$1: still a draft" || bad "$1: published anyway"
}
fresh
env_for 0.6.0-alpha.1
draft v0.6.0-alpha.1 > /dev/null
if run publish.log publish v0.6.0-alpha.1; then
  ok "a pre-release is published"
  [ "$(release v0.6.0-alpha.1 | jq -r '[.draft, .prerelease] | join(" ")')" = "false true" ] \
    && ok "as a GitHub pre-release" || bad "flags: $(release v0.6.0-alpha.1)"
  [ ! -f "$STUB_DIR/latest" ] && ok "a pre-release never becomes latest" || bad "latest: $(cat "$STUB_DIR/latest")"
  grep -q -F "curl $base/download/v0.6.0-alpha.1/prerelease.json" "$STUB_DIR/calls.log" \
    && ok "its prerelease.json is verified from the public URL" || bad "manifest URL not verified"
  grep -q "the stable channel has no release yet" "$work/publish.log" && ok "the stable channel stays empty" || bad "stable channel: $(cat "$work/publish.log")"
else
  bad "pre-release publication: $(cat "$work/publish.log")"
fi
patches=$(grep -c -- "-X PATCH repos/$REPOSITORY/releases/[0-9]* -f tag_name=v0.6.0-alpha.1 -F draft=false" "$STUB_DIR/calls.log" || true)
[ "$patches" -eq 1 ] && ok "published with one update that keeps the tag" || bad "$patches publishing updates with tag_name"
run publish.log publish v0.6.0-alpha.1 && grep -q "already published; verifying only" "$work/publish.log" \
  && ok "re-running stage B changes nothing and verifies again" || bad "re-run: $(cat "$work/publish.log")"
patches=$(grep -c -- "-F draft=false" "$STUB_DIR/calls.log" || true)
[ "$patches" -eq 1 ] && ok "the re-run did not update the release" || bad "the re-run updated the release"

# Stable after the pre-release: latest, and the stable channel serves it.
env_for 0.6.0 "$sha_b"
draft v0.6.0 > /dev/null
if run publish.log publish v0.6.0; then
  [ "$(cat "$STUB_DIR/latest" 2> /dev/null)" = v0.6.0 ] && ok "the newest stable release becomes latest" || bad "latest: $(cat "$STUB_DIR/latest" 2> /dev/null)"
  grep -q -F "curl $base/latest/download/latest.json" "$STUB_DIR/calls.log" \
    && ok "the stable channel's URL announces it" || bad "stable URL not verified"
else
  bad "stable publication: $(cat "$work/publish.log")"
fi
# A newer stable exists: a fix of an older line is not latest.
fresh
env_for 0.7.0 "$sha_a"
draft v0.7.0 > /dev/null
run publish.log publish v0.7.0 || bad "0.7.0: $(cat "$work/publish.log")"
env_for 0.6.1 "$sha_b"
draft v0.6.1 > /dev/null
if run publish.log publish v0.6.1; then
  [ "$(cat "$STUB_DIR/latest")" = v0.7.0 ] && ok "an older stable release does not become latest" || bad "latest moved to $(cat "$STUB_DIR/latest")"
  [ "$(release v0.6.1 | jq -r .prerelease)" = false ] && ok "and is still a stable release" || bad "0.6.1 flags"
else
  bad "0.6.1: $(cat "$work/publish.log")"
fi

echo "== a draft that must not be published"
fresh
env_for 0.6.0-rc.1
id=$(draft v0.6.0-rc.1)
echo tampered >> "$STUB_DIR/assets/$id/DeckPilot_0.6.0-rc.1_amd64.deb"
expect_draft "a changed asset" "does not match SHA256SUMS" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
echo extra > "$STUB_DIR/assets/$id/unexpected.bin"
expect_draft "an asset outside SHA256SUMS and the allowlist" "not application assets: unexpected.bin" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
grep -v -F "DeckPilot_0.6.0-rc.1_amd64.deb.sig" "$STUB_DIR/assets/$id/SHA256SUMS" > "$work/S"
mv "$work/S" "$STUB_DIR/assets/$id/SHA256SUMS"
expect_draft "an asset outside SHA256SUMS" "does not cover exactly the assets" v0.6.0-rc.1
# resum: SHA256SUMS covering the draft's assets again, as stage A writes it.
resum() { (cd "$STUB_DIR/assets/$id" && rm SHA256SUMS && sha256 -- * > ../S && mv ../S SHA256SUMS); }
fresh
id=$(draft v0.6.0-rc.1)
echo plugin > "$STUB_DIR/assets/$id/com.example.clock-1.2.0.dpplugin"
resum
expect_draft "a plugin package covered by SHA256SUMS" "com.example.clock-1.2.0.dpplugin, a plugin package" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
echo '{}' > "$STUB_DIR/assets/$id/timestamp.json"
echo sig > "$STUB_DIR/assets/$id/timestamp.json.minisig"
resum
expect_draft "registry metadata covered by SHA256SUMS" "plugin registry metadata" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
rm "$STUB_DIR/assets/$id/DeckPilot_0.6.0-rc.1_x64.dmg"
expect_draft "a missing artifact" "lacks: DeckPilot_0.6.0-rc.1_x64.dmg" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
rm "$STUB_DIR/assets/$id/prerelease.json"
expect_draft "a missing manifest" "lacks: prerelease.json" v0.6.0-rc.1
# change_manifest <jq filter>: edits the draft's manifest, keeps SHA256SUMS valid.
change_manifest() {
  jq "$1" "$STUB_DIR/assets/$id/prerelease.json" > "$work/m.json"
  mv "$work/m.json" "$STUB_DIR/assets/$id/prerelease.json"
  (cd "$STUB_DIR/assets/$id" && rm SHA256SUMS && sha256 -- * > ../S && mv ../S SHA256SUMS)
}
fresh
id=$(draft v0.6.0-rc.1)
change_manifest 'del(.platforms["windows-x86_64-nsis"])'
expect_draft "a manifest without an update for a platform" "has no update for windows-x86_64-nsis" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
change_manifest '.platforms["linux-x86_64-deb"].url |= sub("/v0.6.0-rc.1/"; "/v0.5.0/")'
expect_draft "a manifest URL of another release" "not to an asset of v0.6.0-rc.1" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
change_manifest '.platforms["darwin-x86_64"].url |= sub("x64.app.tar.gz$"; "x64.zip")'
expect_draft "a manifest URL of a missing asset" "not to an asset of v0.6.0-rc.1" v0.6.0-rc.1
# Release separation: an update is always the platform's own application
# package (docs/marketplace/distribution.md).
fresh
id=$(draft v0.6.0-rc.1)
change_manifest '.platforms["windows-x86_64"].url |= sub("[^/]*$"; "com.example.clock-1.2.0.dpplugin")'
expect_draft "a manifest URL of a plugin package" "com.example.clock-1.2.0.dpplugin, a plugin package" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
change_manifest '.platforms["linux-x86_64"].url = "https://knittingcode.github.io/deckpilot-plugins/v1/timestamp.json"'
expect_draft "a manifest URL of registry metadata" "timestamp.json, plugin registry metadata" v0.6.0-rc.1
for spec in darwin-aarch64:SHA256SUMS darwin-x86_64-app:release-meta.json linux-x86_64-deb:DeckPilot_0.6.0-rc.1_amd64.deb.sig \
  windows-x86_64-nsis:DeckPilot_0.6.0-rc.1_x64_en-US.msi linux-x86_64-appimage:DeckPilot_0.6.0-rc.1_x64.dmg; do
  fresh
  id=$(draft v0.6.0-rc.1)
  change_manifest ".platforms[\"${spec%%:*}\"].url |= sub(\"[^/]*\$\"; \"${spec#*:}\")"
  expect_draft "a manifest pointing ${spec%%:*} to ${spec#*:}" "not to the application's updater package" v0.6.0-rc.1
done
# The per-platform check compares with the pinned DOWNLOAD_PREFIX
# (common.sh) byte for byte: the right package under the repository's
# renamed spelling is still not the update installed clients accept.
fresh
id=$(draft v0.6.0-rc.1)
jq -r '.platforms[].url' "$STUB_DIR/assets/$id/prerelease.json" | grep -v -q -F "https://github.com/knittingcode/DeckPilot/releases/download/v0.6.0-rc.1/" \
  && bad "the draft's manifest is not under the pinned prefix" || ok "every update of the draft is under the pinned DeckPilot prefix"
change_manifest '.platforms["linux-x86_64-deb"].url |= sub("knittingcode/DeckPilot"; "knittingcode/deckpilot")'
expect_draft "the right package under the renamed repository's spelling" "not to an asset of v0.6.0-rc.1" v0.6.0-rc.1
# Percent-encoded dot segments and separators (any case, also double
# encoded): a URL parser resolves `%2e%2e` to `..` and so out of the
# release; the URL as written is never an asset of this tag.
for edit in 'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1/%2e%2e/v0.6.0-rc.1/")' \
  'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1/%2E%2E/v0.6.0-rc.1/")' \
  'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1/%2e%2E/v0.6.0-rc.1/")' \
  'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1/%252e%252e/v0.6.0-rc.1/")' \
  'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1%2F")' \
  'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1%2f")' \
  'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1%5C")' \
  'sub("/v0.6.0-rc.1/"; "/v0.6.0-rc.1/%5c")' \
  'sub("/download/v0.6.0-rc.1/"; "/download/%2e%2e/download/v0.6.0-rc.1/")' \
  'sub("[.]deb$"; "%2edeb")'; do
  fresh
  id=$(draft v0.6.0-rc.1)
  change_manifest ".platforms[\"linux-x86_64-deb\"].url |= $edit"
  expect_draft "an encoded manifest URL ($(jq -r '.platforms["linux-x86_64-deb"].url' "$STUB_DIR/assets/$id/prerelease.json"))" \
    "not to an asset of v0.6.0-rc.1" v0.6.0-rc.1
done
fresh
id=$(draft v0.6.0-rc.1)
change_manifest '.platforms["linux-aarch64"] = .platforms["linux-x86_64"]'
expect_draft "a manifest with an update for an unknown platform" "linux-aarch64, which is not an application platform" v0.6.0-rc.1
# A plugin host is an application component: inside the installers, never
# an asset of its own. Such a release publishes as any other.
fresh
id=$(draft v0.6.0-rc.1)
for name in DeckPilot_0.6.0-rc.1_amd64.deb DeckPilot_0.6.0-rc.1_amd64.AppImage DeckPilot_0.6.0-rc.1_x64-setup.exe; do
  printf 'installer with /usr/lib/DeckPilot/deckpilot-plugin-host\n' > "$STUB_DIR/assets/$id/$name"
done
resum
run publish.log publish v0.6.0-rc.1 && ok "installers that bundle the plugin host are published" \
  || bad "plugin host inside the installers: $(cat "$work/publish.log")"
# So are bundled first-party plugins, with their pins.
fresh
id=$(draft v0.6.0-rc.1)
for name in DeckPilot_0.6.0-rc.1_amd64.deb DeckPilot_0.6.0-rc.1_amd64.AppImage DeckPilot_0.6.0-rc.1_x64-setup.exe; do
  printf 'installer with /usr/lib/DeckPilot/bundled/pins.json and bundled/deckpilot.example-default/plugin.wasm\n' \
    > "$STUB_DIR/assets/$id/$name"
done
resum
run publish.log publish v0.6.0-rc.1 && ok "installers that bundle first-party plugins are published" \
  || bad "bundled plugins inside the installers: $(cat "$work/publish.log")"
fresh
id=$(draft v0.6.0-rc.1)
change_manifest '.version = "0.6.0-rc.0"'
expect_draft "a manifest of another version" "announces 0.6.0-rc.0, expected 0.6.0-rc.1" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
jq '.commit = "'"$sha_b"'"' "$STUB_DIR/assets/$id/release-meta.json" > "$work/m.json"
mv "$work/m.json" "$STUB_DIR/assets/$id/release-meta.json"
(cd "$STUB_DIR/assets/$id" && rm SHA256SUMS && sha256 -- * > ../S && mv ../S SHA256SUMS)
expect_draft "a signing record of another commit" "release-meta.json has commit" v0.6.0-rc.1
fresh
draft v0.6.0-rc.1 > /dev/null
VERIFY_RELEASE=false expect_draft "a failed updater signature" "updater signatures do not verify" v0.6.0-rc.1
fresh
draft v0.6.0-rc.1 > /dev/null
echo "$sha_b" > "$STUB_DIR/tags/v0.6.0-rc.1"
expect_draft "a tag moved after stage A" "now points to" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
"$GH" api -X PATCH "repos/$REPOSITORY/releases/$id" -f tag_name=v0.6.0-rc.1 -f body=" " > /dev/null
expect_draft "no release notes" "has no release notes" v0.6.0-rc.1
fresh
id=$(draft v0.6.0-rc.1)
# As on v0.6.0-alpha.1: an update without tag_name detaches the draft.
"$GH" api -X PATCH "repos/$REPOSITORY/releases/$id" -f body="notes" > /dev/null
[ "$(jq -r .tag_name "$STUB_DIR/releases/$id.json")" != v0.6.0-rc.1 ] \
  && ok "the stub detaches a draft updated without tag_name, as GitHub does" || bad "the stub kept the tag"
expect_failure "a draft detached from its tag" "there is no release for v0.6.0-rc.1" publish v0.6.0-rc.1
[ "$(jq -r .draft "$STUB_DIR/releases/$id.json")" = true ] && ok "a detached draft is never published" || bad "a detached draft was published"
fresh
expect_failure "no release at all" "there is no release" publish v0.6.0-rc.1

echo "== recovery"
fresh
env_for 0.6.0-rc.2
id=$(draft v0.6.0-rc.2)
# Publication succeeds, but an asset is not downloadable afterwards (e.g.
# removed by hand): verification fails, the release stays published, and
# stage B is re-run once it is fixed.
mv "$STUB_DIR/assets/$id/DeckPilot_0.6.0-rc.2_x64.dmg" "$work/held.dmg"
"$GH" api -X PATCH "repos/$REPOSITORY/releases/$id" -f tag_name=v0.6.0-rc.2 -F draft=false -F prerelease=true -f make_latest=false > /dev/null
expect_failure "verification after publication finds a missing download" "cannot be downloaded" publish v0.6.0-rc.2
mv "$work/held.dmg" "$STUB_DIR/assets/$id/DeckPilot_0.6.0-rc.2_x64.dmg"
run publish.log publish v0.6.0-rc.2 && ok "re-running stage B after the fix verifies it" || bad "recovery: $(cat "$work/publish.log")"
# Failed stage A: the draft is discarded and built again; published
# releases are never deleted.
env_for 0.6.0-rc.3
draft v0.6.0-rc.3 > /dev/null
run discard.log "$here/discard-draft.sh" v0.6.0-rc.3 && [ -z "$(release v0.6.0-rc.3)" ] \
  && ok "a failed draft is discarded" || bad "discard: $(cat "$work/discard.log")"
draft v0.6.0-rc.3 > /dev/null && ok "and built again" || bad "rebuilding the draft"
expect_failure "a published release is never discarded" "is published" "$here/discard-draft.sh" v0.6.0-rc.2
[ "$(release v0.6.0-rc.2 | jq -r .draft)" = false ] && ok "the published release is untouched" || bad "published release changed"

echo "== a published manifest with encoded URLs"
# Verification after publication compares every package URL with the
# verified asset's URL as written: an encoded dot segment or separator
# never passes, even where it would resolve to the same asset.
for edit in 'sub("/v0.6.0-rc.4/"; "/v0.6.0-rc.4/%2e%2e/v0.6.0-rc.4/")' \
  'sub("/v0.6.0-rc.4/"; "/v0.6.0-rc.4/%2E%2E/v0.6.0-rc.4/")' \
  'sub("/v0.6.0-rc.4/"; "/v0.6.0-rc.4/%252e%252e/v0.6.0-rc.4/")' \
  'sub("/v0.6.0-rc.4/"; "/v0.6.0-rc.4/x%2f..%2f")' \
  'sub("/v0.6.0-rc.4/"; "/v0.6.0-rc.4/x%5C..%5C")'; do
  fresh
  env_for 0.6.0-rc.4
  id=$(draft v0.6.0-rc.4)
  run publish.log publish v0.6.0-rc.4 || bad "publishing v0.6.0-rc.4: $(cat "$work/publish.log")"
  change_manifest ".platforms[\"linux-x86_64-deb\"].url |= $edit"
  expect_failure "a published encoded manifest URL ($(jq -r '.platforms["linux-x86_64-deb"].url' "$STUB_DIR/assets/$id/prerelease.json"))" \
    "which is not a verified asset of v0.6.0-rc.4" publish v0.6.0-rc.4
done

echo "== the renamed repository (knittingcode/deckpilot)"
# GitHub now reports the repository as knittingcode/deckpilot. Installed
# builds accept only manifest URLs under deckpilot_update::DOWNLOAD_PREFIX
# (case-sensitive), so the pipeline pins that prefix (common.sh).
client_prefix=$(sed -n 's/^pub const DOWNLOAD_PREFIX: &str = "\(.*\)";$/\1/p' "$here/../../crates/deckpilot-update/src/lib.rs")
# shellcheck disable=SC2016
pipeline_prefix=$(bash -c 'source "$1"; printf %s "$DOWNLOAD_PREFIX"' _ "$here/common.sh")
[ -n "$client_prefix" ] && [ "$pipeline_prefix" = "$client_prefix" ] && [ "$pipeline_prefix" = "$base/download/" ] \
  && ok "the pipeline's pinned prefix is the client's DOWNLOAD_PREFIX" \
  || bad "pinned prefix '$pipeline_prefix', client '$client_prefix'"
saved_repository="$REPOSITORY"
unset REPOSITORY
export GITHUB_REPOSITORY=knittingcode/deckpilot
fresh
env_for 0.6.0-alpha.4
id=$(draft v0.6.0-alpha.4)
manifest="$STUB_DIR/assets/$id/prerelease.json"
[ "$(jq -r --arg p "$base/download/v0.6.0-alpha.4/" '[.platforms[].url | select(startswith($p) | not)] | length' "$manifest")" = 0 ] \
  && ok "with GITHUB_REPOSITORY=knittingcode/deckpilot the manifest uses the pinned DeckPilot prefix" \
  || bad "manifest URLs: $(jq -r '.platforms[].url' "$manifest" | sort -u | tr '\n' ' ')"
! grep -q -F "knittingcode/deckpilot" "$manifest" && ok "and never the repository's current spelling" || bad "lowercase URL in the manifest"
if run publish.log publish v0.6.0-alpha.4; then
  ok "publish.sh accepts it and publishes"
  grep -q -F -- "-X PATCH repos/knittingcode/deckpilot/releases/$id" "$STUB_DIR/calls.log" \
    && ok "the API is addressed by GITHUB_REPOSITORY" || bad "API calls: $(grep PATCH "$STUB_DIR/calls.log")"
  grep -q -F "curl $base/download/v0.6.0-alpha.4/prerelease.json" "$STUB_DIR/calls.log" \
    && ok "the published manifest is verified at the pinned URL" || bad "manifest URL not verified"
else
  bad "publication under the renamed repository: $(cat "$work/publish.log")"
fi
# What an unpinned pipeline would have produced: URLs from GITHUB_REPOSITORY.
env_for 0.6.0-alpha.5
id=$(draft v0.6.0-alpha.5)
assets="$STUB_DIR/assets/$id"
sed 's|https://github.com/knittingcode/DeckPilot/releases/download/|https://github.com/knittingcode/deckpilot/releases/download/|g' \
  "$assets/prerelease.json" > "$work/lower.json" && mv "$work/lower.json" "$assets/prerelease.json"
(cd "$assets" && rm SHA256SUMS && sha256 -- * > "$work/SHA256SUMS" && mv "$work/SHA256SUMS" SHA256SUMS)
expect_draft "manifest URLs in the repository's new spelling (installed clients reject them)" \
  "points to https://github.com/knittingcode/deckpilot/releases/download/v0.6.0-alpha.5/" v0.6.0-alpha.5
unset GITHUB_REPOSITORY
export REPOSITORY="$saved_repository"

echo
echo "$passed passed, $failures failed (work dir: $work)"
[ "$failures" -eq 0 ]
