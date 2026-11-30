#!/usr/bin/env bash
# Tests native-changes.sh: which pull requests run the macOS end to end leg.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/native-changes.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/native-changes-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
failures=0

# expect true|false <changed file>...
expect() {
  local expected="native=$1"
  shift
  printf '%s\n' "$@" > "$work/changed"
  : > "$work/out"
  GITHUB_OUTPUT="$work/out" "$script" "$work/changed" 2> /dev/null
  local actual
  actual=$(cat "$work/out")
  if [ "$actual" = "$expected" ]; then
    echo "ok   $expected: $*"
  else
    echo "FAIL $*: got '$actual', expected '$expected'"
    failures=$((failures + 1))
  fi
}

# Frontend and documentation only: the macOS leg is skipped.
expect false apps/desktop/src/App.tsx
expect false apps/desktop/src/locales/pl/settings.json apps/desktop/src/index.css
expect false apps/desktop/package.json pnpm-lock.yaml package.json
expect false apps/desktop/vite.config.ts apps/desktop/tsconfig.app.json apps/desktop/index.html
expect false apps/desktop/scripts/i18n-check.mjs docs/workflow-graphs.md README.md
expect false crates/deckpilot-core/README.md
# Anything native runs it.
expect true apps/desktop/src/App.tsx apps/desktop/src-tauri/src/lib.rs
expect true apps/desktop/src-tauri/tauri.conf.json
expect true apps/agent/src/main.rs
expect true crates/deckpilot-plugin-store/src/lib.rs
expect true plugins/runtime/crates/host/src/main.rs
expect true modules/github/module.json
expect true Cargo.lock
expect true .github/workflows/desktop-e2e.yml
expect true tools/ci/native-changes.sh
# Look-alikes are native.
expect true apps/desktop-extra/src/x.ts apps/desktop/src-tauri/build.rs
expect true apps/desktop/package.json.orig
expect true docsx/a.txt

# Any other event, and an empty list, run every leg.
: > "$work/out"
GITHUB_OUTPUT="$work/out" EVENT_NAME=push "$script" 2> /dev/null
if [ "$(cat "$work/out")" = native=true ]; then echo "ok   push: native=true"; else
  echo "FAIL push: $(cat "$work/out")"; failures=$((failures + 1)); fi
: > "$work/empty"
: > "$work/out"
GITHUB_OUTPUT="$work/out" "$script" "$work/empty" 2> /dev/null
if [ "$(cat "$work/out")" = native=true ]; then echo "ok   no files: native=true"; else
  echo "FAIL no files: $(cat "$work/out")"; failures=$((failures + 1)); fi

if [ "$failures" -gt 0 ]; then
  echo "native changes: $failures case(s) failed"
  exit 1
fi
echo "native changes: all cases passed"
