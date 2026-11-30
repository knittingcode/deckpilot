#!/usr/bin/env bash
# Whether a pull request changes anything besides the frontend and the
# documentation: writes `native=true|false` to GITHUB_OUTPUT (or stdout).
#
#   tools/ci/native-changes.sh [<changed files list>]
#
# The Desktop end to end workflow runs its macOS leg (the marketplace at
# the command layer: the agent, the plugin host and the app's Rust
# commands, no frontend) only when this is true; the Linux and Windows
# legs drive the UI and always run. Frontend-only means every changed file
# is one of: apps/desktop/src/**, apps/desktop/public/**, the desktop
# package's own web build files (index.html, package.json, tsconfig*.json,
# vite.config.ts, components.json, scripts/**), the root package.json,
# pnpm-lock.yaml and pnpm-workspace.yaml, docs/** or a Markdown file.
# Anything else, a rename (counted at both paths, --no-renames), any event
# but a pull request, or a diff that cannot be computed gives true: when in
# doubt, run.
#
# Without a list, the changed files are those between the pull request's
# merge commit and its base (HEAD^1..HEAD, checkout with fetch-depth 2), as
# in tools/ci/changed-paths.sh.
set -euo pipefail

out="${GITHUB_OUTPUT:-/dev/stdout}"
native() {
  echo "$1" >&2
  echo "native=true" >> "$out"
  exit 0
}

if [ "$#" -gt 0 ]; then
  changed=$(cat "$1")
elif [ "${EVENT_NAME:-pull_request}" != pull_request ]; then
  native "event ${EVENT_NAME}: every leg runs"
elif ! changed=$(git diff --no-renames --name-only HEAD^1 HEAD 2> /dev/null); then
  native "the changed files cannot be determined: every leg runs"
fi
[ -n "$changed" ] || native "no changed files: every leg runs"

frontend='^apps/desktop/(src/|public/|scripts/|index\.html$|package\.json$|tsconfig[^/]*\.json$|vite\.config\.ts$|components\.json$)|^(package\.json|pnpm-lock\.yaml|pnpm-workspace\.yaml)$|^docs/|\.md$'
others=$(grep -v -E "$frontend" <<< "$changed" || true)
if [ -n "$others" ]; then
  echo "changes beyond the frontend and the documentation:" >&2
  while IFS= read -r file; do echo "  $file"; done <<< "$others" >&2
  echo "native=true" >> "$out"
else
  echo "only frontend and documentation files change" >&2
  echo "native=false" >> "$out"
fi
