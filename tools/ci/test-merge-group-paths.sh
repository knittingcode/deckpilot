#!/usr/bin/env bash
# Tests merge-group-paths.sh: which merge queue groups start a path-filtered
# workflow's jobs, by the workflow's own on.pull_request.paths.
set -euo pipefail
# The script writes to GITHUB_OUTPUT, which a runner sets: each case points
# it at its own file.

dir="$(cd "$(dirname "$0")" && pwd)"
script="$dir/merge-group-paths.sh"
workflows="$(cd "$dir/../../.github/workflows" && pwd)"
work=$(mktemp -d "${TMPDIR:-/tmp}/merge-group-paths-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
failures=0

# expect true|false <workflow file> <changed file>...
expect() {
  local expected="$1" workflow="$2"
  shift 2
  printf '%s\n' "$@" > "$work/changed"
  : > "$work/out"
  GITHUB_OUTPUT="$work/out" "$script" "$workflow" "$work/changed" 2> /dev/null || true
  if [ "$(cat "$work/out")" = "run=$expected" ]; then
    echo "ok   $(basename "$workflow"): $*"
  else
    echo "FAIL $(basename "$workflow"): $*: got '$(cat "$work/out")', expected 'run=$expected'"
    failures=$((failures + 1))
  fi
}

# The translation, on a fixture: `**` crosses directories, `*` does not,
# `.` is literal, whole paths only, comments and other events' lists ignored.
cat > "$work/fixture.yml" <<'YAML'
on:
  push:
    branches: [main]
    paths:
      - pushed-only/**
  pull_request:
    paths:
      # A comment between the items.
      - src/**
      - crates/lib-*/**
      - Cargo.lock # a trailing comment
      - tools/build.sh
  merge_group:
    types: [checks_requested]
  workflow_dispatch:
YAML
f="$work/fixture.yml"
expect true "$f" src/main.rs
expect true "$f" src/a/b/c.rs
expect true "$f" docs/x.md crates/lib-core/src/lib.rs
expect false "$f" crates/lib-core
expect false "$f" crates/other/src/lib.rs
expect true "$f" Cargo.lock
expect false "$f" Cargo-lock
expect false "$f" sub/Cargo.lock
expect false "$f" Cargo.lock.bak
expect true "$f" tools/build.sh
expect false "$f" tools/build.shx
expect false "$f" pushed-only/x
expect false "$f" docs/x.md README.md
# When in doubt, run: no list, an untranslated pattern, no changed files.
printf 'on:\n  pull_request:\n  merge_group:\n' > "$work/nolist.yml"
expect true "$work/nolist.yml" docs/x.md
printf 'on:\n  pull_request:\n    paths:\n      - "src/**"\n' > "$work/quoted.yml"
expect true "$work/quoted.yml" docs/x.md
printf 'on:\n  pull_request:\n    paths:\n      - src/**\n      - !src/x\n' > "$work/negated.yml"
expect true "$work/negated.yml" docs/x.md
expect true "$f" ""
# The list of a workflow without a paths filter: a `PATHS: |` block.
cat > "$work/block.yml" <<'YAML'
on:
  pull_request:
jobs:
  job:
    steps:
      - id: paths
        env:
          PATHS: |
            src/**
            Cargo.lock

          OTHER: x
        run: true
YAML
expect true "$work/block.yml" src/main.rs
expect true "$work/block.yml" docs/x.md Cargo.lock
expect false "$work/block.yml" docs/x.md
# The block ends at the next key (OTHER would be an untranslated pattern).
expect false "$work/block.yml" OTHER: x
# The same with Windows line endings (a checkout with core.autocrlf).
sed 's/$/\r/' "$work/block.yml" > "$work/block-crlf.yml"
expect true "$work/block-crlf.yml" Cargo.lock
expect false "$work/block-crlf.yml" docs/x.md

# The changed files of an event, from git (no list file), in a throwaway
# repository: base -- a docs change on main, and a pull request's merge
# commit. event <expected> <name> [<base sha>]
repo="$work/repo"
git init -q "$repo"
g() { git -C "$repo" -c user.name=test -c user.email=test@example.invalid -c commit.gpgsign=false "$@"; }
mkdir -p "$repo/src" "$repo/docs"
echo a > "$repo/src/main.rs"; echo a > "$repo/docs/x.md"
g add -A; g commit -q -m base
base=$(g rev-parse HEAD)
g checkout -q -b topic
echo b > "$repo/docs/x.md"; g commit -q -am docs
docs=$(g rev-parse HEAD)
echo b > "$repo/src/main.rs"; g commit -q -am code
code=$(g rev-parse HEAD)
event() {
  local expected="$1" name="$2" base_sha="${3:-}"
  : > "$work/out"
  (cd "$repo" && EVENT_NAME="$name" BASE_SHA="$base_sha" GITHUB_OUTPUT="$work/out" "$script" "$f" 2> /dev/null) || true
  if [ "$(cat "$work/out")" = "run=$expected" ]; then echo "ok   $name ${base_sha:0:7} -> $(g rev-parse --short HEAD)"; else
    echo "FAIL $name ${base_sha:0:7} -> $(g rev-parse --short HEAD): got '$(cat "$work/out")', expected 'run=$expected'"
    failures=$((failures + 1))
  fi
}
g checkout -q --detach "$docs"
event false push "$base"
event false merge_group "$base"
event true push 0000000000000000000000000000000000000000
event true push ""
event true push "not-a-sha"
event true push 1111111111111111111111111111111111111111
# Not a merge commit: run.
event true pull_request
g checkout -q --detach "$code"
event true push "$docs"
event true push "$base"
# The pull request's merge commit (HEAD^1 the base, HEAD^2 the head).
g checkout -q --detach "$base"
g merge -q --no-ff -m merge "$docs"
event false pull_request
g checkout -q --detach "$base"
g merge -q --no-ff -m merge "$code"
event true pull_request
# File names git would quote (non-ASCII, a space, a quote, a backslash, a
# newline) match as they are, in every event.
g checkout -q --detach "$docs"
mkdir -p "$repo/src/dir with space"
echo x > "$repo/src/é.rs"
g add -A; g commit -q -m "non-ASCII"
nonascii=$(g rev-parse HEAD)
g checkout -q --detach "$docs"
echo x > "$repo/src/dir with space/a \"quoted\" \\ name.rs"
g add -A; g commit -q -m "space, quote, backslash"
quoted=$(g rev-parse HEAD)
g checkout -q --detach "$docs"
echo x > "$repo/src/new
line.rs"
g add -A; g commit -q -m "newline"
newline=$(g rev-parse HEAD)
for head in "$nonascii" "$quoted" "$newline"; do
  g checkout -q --detach "$head"
  event true push "$docs"
  event true merge_group "$docs"
  g checkout -q --detach "$base"
  g merge -q --no-ff -m merge "$head"
  event true pull_request
done
# Such a name outside the paths still skips.
g checkout -q --detach "$docs"
echo x > "$repo/docs/é \"x\".md"
g add -A; g commit -q -m "docs with a quoted name"
event false push "$docs"
# Any other event runs, whatever changed.
g checkout -q --detach "$docs"
event true workflow_dispatch "$base"
event true "" "$base"

# The real workflows that use it: each list is read, a docs-only group
# skips, and a file of the list runs.
while read -r name file; do
  set -- "$name" "$file"
  grep -q '^  merge_group:' "$workflows/$1" || { echo "FAIL $1: no merge_group trigger"; failures=$((failures + 1)); }
  grep -q "merge-group-paths.sh .github/workflows/$1" "$workflows/$1" \
    || { echo "FAIL $1: does not check its own file"; failures=$((failures + 1)); }
  expect false "$workflows/$1" docs/development.md CHANGELOG.md
  expect true "$workflows/$1" docs/development.md "$2"
  # The workflow's own file is always in its list.
  expect true "$workflows/$1" ".github/workflows/$1"
done << 'CASES'
desktop-e2e.yml apps/desktop/src/App.tsx
plugins-agent.yml crates/deckpilot-plugin-store/src/lib.rs
compatibility.yml tools/compat/run.sh
plugin-runtime.yml plugins/runtime/crates/host/src/main.rs
release-tests.yml .github/workflows/ci.yml
advisories.yml plugins/runtime/Cargo.lock
website.yml website/src/index.astro
CASES
# Any crate or module can reach the agent's plugin build.
expect true "$workflows/plugins-agent.yml" crates/deckpilot-core/src/lib.rs
expect true "$workflows/plugins-agent.yml" modules/terminal/src/lib.rs
expect true "$workflows/plugins-agent.yml" tools/ci/install-linux-deps.sh
expect true "$workflows/plugins-agent.yml" tools/ci/merge-group-paths.sh
expect true "$workflows/plugins-agent.yml" tools/release-pipeline/common.sh
expect false "$workflows/plugins-agent.yml" apps/desktop/src/App.tsx tools/dev/src/main.rs
# Required checks (plugins-agent.yml): the workflow must start for every
# pull request, merge group and push to main, and its legs report under
# their names, so no paths filter on any trigger and no job-level `if` or
# `needs`; the list is the PATHS block.
required=plugins-agent.yml
{
  if awk '/^on:/ { on = 1; next } on && /^[^ #]/ { on = 0 } on && /^ +paths(-ignore)?:/' "$workflows/$required" | grep -q .; then
    echo "FAIL $required: a paths filter on a trigger"; failures=$((failures + 1))
  else echo "ok   $required: no paths filter"; fi
  if grep -E -q '^    (if|needs):' "$workflows/$required"; then
    echo "FAIL $required: a job-level if or needs"; failures=$((failures + 1))
  else echo "ok   $required: no job-level if or needs"; fi
  grep -q '^          PATHS: |' "$workflows/$required" \
    || { echo "FAIL $required: no PATHS block"; failures=$((failures + 1)); }
}
expect false "$workflows/plugin-runtime.yml" plugins/first-party/bundled.json

if [ "$failures" -gt 0 ]; then
  echo "$failures failed"
  exit 1
fi
echo "all passed"
