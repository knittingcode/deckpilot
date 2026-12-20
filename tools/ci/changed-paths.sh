#!/usr/bin/env bash
# Decides which optional (not required) CI jobs a pull request needs, from
# the files it changes. Writes `<group>=true|false` to GITHUB_OUTPUT (or
# stdout) for each group below.
#
#   tools/ci/changed-paths.sh [<changed files list>]
#
# Without a list, the changed files are those between the pull request's
# merge commit and its base (HEAD^1..HEAD, checkout with fetch-depth 2).
# For a merge queue group (EVENT_NAME=merge_group) they are those between
# the group's base commit (BASE_SHA, fetched here) and its head (HEAD),
# i.e. every pull request in the group. A moved file counts at its old and
# its new path (--no-renames). Any other event (e.g. a push to
# main), or a diff that cannot be computed, turns every group on: when in
# doubt, run.
set -euo pipefail
# Bytes, not characters: a file name that is not valid in the runner's
# locale still matches.
export LC_ALL=C
# The changed files between two commits, one per line: read NUL-separated
# (-z), never quoted (a name with a space, a quote or non-ASCII characters
# matches as it is); a newline inside a name becomes \001.
changed_files() {
  git diff -z --no-renames --name-only "$1" "$2" 2> /dev/null | tr '\n\0' '\001\n'
}

groups="packaging keystore release_manifest dev_tools upgrade"
# The paths of a group: an extended regular expression on whole paths.
pattern() {
  case "$1" in
    # Package checks: files that change what is bundled or how. Plain
    # source changes are covered by the Rust jobs here and by the Packaging
    # runs on main and nightly.
    # The plugin runtime is an application component: the host
    # (plugins/runtime), the bundled first-party plugins
    # (plugins/first-party), their pins compiled into the agent
    # (crates/deckpilot-plugin-bundled) and their check.
    packaging) echo '^apps/desktop/src-tauri/(tauri[^/]*\.json$|build\.rs$|Cargo\.toml$|capabilities/|entitlements/|icons/|app-icon\.svg$)|^\.github/scripts/(verify-macos-app|apple-certificate)\.sh$|^apps/agent/(build\.rs|Cargo\.toml|Info\.plist)$|^crates/deckpilot-distribution/|^crates/deckpilot-plugin-bundled/|^plugins/(first-party|runtime)/|^tools/release-pipeline/check-bundled-plugins\.sh$|^packaging/|^tools/ci/(check-|test-check-|install-linux-deps|msi-version|rust-pinned-toolchain|sign-macos-|stage-plugin-runtime|throwaway-updater-key|updater-fragment|changed-paths)|^\.github/workflows/(packaging|release)\.yml$|^Cargo\.(lock|toml)$|^apps/desktop/package\.json$' ;;
    # Real credential stores.
    keystore) echo '^crates/deckpilot-keystore/|^tools/ci/with-keyring\.sh$|^\.github/workflows/ci\.yml$' ;;
    # Assembly of the release's latest.json, including the pinned download
    # prefix (common.sh) and the client checks it must satisfy; also the
    # release scripts' own tests, among them the Linux packages' udev
    # maintainer scripts (packaging/linux, tools/ci/test-udev-scripts.sh).
    release_manifest) echo '^tools/ci/|^packaging/linux/|^tools/release-pipeline/common\.sh$|^crates/deckpilot-update/|^\.github/workflows/(release|ci)\.yml$' ;;
    # The upgrade from the latest published release to this commit's Linux
    # packages (Packaging, jobs "Upgrade tools" and "Upgrade from the
    # release"; tools/ci/check-upgrade.sh): the storage and its migrations,
    # the updater, the release it starts from (and its schema), the deckpilot-dev helpers it
    # drives the agents with, and the check itself. Changes that affect
    # bundling run it too (group `packaging`).
    upgrade) echo '^crates/deckpilot-storage/|^crates/deckpilot-update/|^apps/desktop/src-tauri/src/updates|^tools/release-pipeline/compat-baseline$|^tools/compat/schema-of\.sh$|^tools/dev/src/|^crates/deckpilot-ipc/|^apps/agent/src/service/security\.rs$|^\.github/updater\.pub$|^tools/release-smoke/(download|common)\.sh$' ;;
    # The worktree and build cache scripts of tools/dev and their tests,
    # and the maintainer's merge gate (tools/ci/merge-gate.sh) and its test.
    dev_tools) echo '^tools/dev/[^/]+\.sh$|^tools/dev/tests/|^tools/ci/(test-)?merge-gate\.sh$|^\.github/workflows/ci\.yml$' ;;
  esac
}

out="${GITHUB_OUTPUT:-/dev/stdout}"
all() {
  echo "$1; running every optional job" >&2
  for group in $groups; do echo "$group=true" >> "$out"; done
  exit 0
}

if [ "$#" -gt 0 ]; then
  changed=$(cat "$1")
elif [ "${EVENT_NAME:-pull_request}" = merge_group ]; then
  base="${BASE_SHA:-}"
  if [ -z "$base" ] || ! git fetch --quiet --no-tags --depth=1 origin "$base" 2> /dev/null \
    || ! changed=$(changed_files "$base" HEAD); then
    all "the changed files of the merge group cannot be determined"
  fi
elif [ "${EVENT_NAME:-pull_request}" != pull_request ]; then
  all "event ${EVENT_NAME}"
elif ! changed=$(changed_files HEAD^1 HEAD); then
  all "the changed files cannot be determined"
fi

echo "changed files:" >&2
while IFS= read -r file; do echo "  $file"; done <<< "$changed" >&2
for group in $groups; do
  if echo "$changed" | grep -q -E "$(pattern "$group")"; then
    echo "$group=true" >> "$out"
  else
    echo "$group=false" >> "$out"
  fi
done
