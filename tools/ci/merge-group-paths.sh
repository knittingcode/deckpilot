#!/usr/bin/env bash
# Whether a path-filtered workflow's jobs need to run for this event.
# Writes `run=true|false` to GITHUB_OUTPUT (or stdout).
#
#   tools/ci/merge-group-paths.sh <workflow file> [<changed files list>]
#
# The paths are read from the workflow file, so there is one list to
# maintain: its `on.pull_request.paths`, or, for a workflow that has no
# paths filter so that its jobs always start and report (a required
# check, plugins-agent.yml), the lines of a `PATHS: |` block in it. Each
# is a GitHub filter pattern.
#
# The changed files, by event (EVENT_NAME):
#   merge_group   between the group's base commit (BASE_SHA, fetched here)
#                 and its head (HEAD): every pull request in the group.
#                 GitHub applies `paths` filters to push and pull_request
#                 events only; a merge_group event always starts the
#                 workflow.
#   pull_request  between the pull request's merge commit (HEAD, checkout
#                 with fetch-depth 2) and its first parent, the base, as
#                 tools/ci/changed-paths.sh does.
#   push          between the push's previous head (BASE_SHA, i.e.
#                 github.event.before, fetched here unless present) and
#                 its new head (HEAD).
# With a list file, those files are used instead (tests).
#
# When in doubt, run: any other event (workflow_dispatch), a missing or
# unreadable list, a pattern this script does not translate (negation,
# character classes, braces), a pull request checkout that is not a merge
# commit, a push without a previous head (a new branch) or a diff that
# cannot be computed gives run=true. A moved file counts at its old and its
# new path (--no-renames). File names are read NUL-separated (-z), never
# quoted; a newline inside a name becomes \001, so each name stays one line.
set -euo pipefail
# Bytes, not characters: a file name that is not valid in the runner's
# locale still matches `.`.
export LC_ALL=C

out="${GITHUB_OUTPUT:-/dev/stdout}"
run() {
  echo "$1; running the workflow" >&2
  echo "run=true" >> "$out"
  exit 0
}

workflow="${1:-}"
[ -n "$workflow" ] && [ -r "$workflow" ] || run "workflow file '${workflow}' not readable"

# The changed files between two commits, one per line, unquoted.
changed_files() {
  git diff -z --no-renames --name-only "$1" "$2" 2> /dev/null | tr '\n\0' '\001\n'
}

# Whether BASE_SHA is a commit here, fetching it (depth 1) when it is not.
have_base() {
  [[ "${BASE_SHA:-}" =~ ^[0-9a-f]{40}$ ]] && [ "$BASE_SHA" != 0000000000000000000000000000000000000000 ] || return 1
  git cat-file -e "$BASE_SHA^{commit}" 2> /dev/null \
    || git fetch --quiet --no-tags --depth=1 origin "$BASE_SHA" 2> /dev/null
}

if [ "$#" -gt 1 ]; then
  changed=$(cat "$2")
else
  case "${EVENT_NAME:-}" in
    merge_group | push)
      if ! have_base || ! changed=$(changed_files "$BASE_SHA" HEAD); then
        run "the changed files of the ${EVENT_NAME} cannot be determined"
      fi
      ;;
    pull_request)
      # The merge commit GitHub made for the pull request: two parents.
      if ! git rev-parse --verify --quiet HEAD^2 > /dev/null \
        || ! changed=$(changed_files HEAD^1 HEAD); then
        run "the changed files of the pull request cannot be determined"
      fi
      ;;
    *) run "event '${EVENT_NAME:-}' has no changed files to check" ;;
  esac
fi
[ -n "$changed" ] || run "no changed files"

# The items of on.pull_request.paths: the block from a two-space
# `pull_request:` key to the next two-space key, its four-space `paths:`
# key, and the six-space `- item` lines under it (comments skipped).
patterns=$(awk '
  /^  pull_request:[[:space:]]*$/ { in_pr = 1; next }
  in_pr && /^  [^ #]/ { in_pr = 0; in_paths = 0 }
  !in_pr { next }
  /^    paths:[[:space:]]*$/ { in_paths = 1; next }
  in_paths && /^    [^ #]/ { in_paths = 0 }
  in_paths && /^      - / { sub(/^      - /, ""); sub(/[[:space:]]+#.*$/, ""); print }
' "$workflow")
# Otherwise the lines of a `PATHS: |` literal block (any indentation),
# up to the first line indented no deeper than its key.
[ -n "$patterns" ] || patterns=$(awk '
  in_block && /^[[:space:]]*$/ { next }
  in_block {
    match($0, /^ */)
    if (RLENGTH <= key) { exit }
    sub(/^ +/, ""); sub(/[[:space:]]+$/, ""); print; next
  }
  /^ *PATHS: [|][[:space:]]*$/ { match($0, /^ */); key = RLENGTH; in_block = 1 }
' "$workflow")
[ -n "$patterns" ] || run "no on.pull_request.paths and no PATHS block in $workflow"

# A GitHub filter pattern as an extended regular expression on whole paths:
# `**` any characters, `*` any characters but `/`, `.` literal. Anything
# else outside [A-Za-z0-9._/-] (quotes included) is not translated.
regex=""
while IFS= read -r pattern; do
  case "$pattern" in
    *[!A-Za-z0-9._/*-]* | "") run "pattern '$pattern' is not translated" ;;
  esac
  part=$(printf '%s' "$pattern" | sed -e 's/\./\\./g' -e 's/\*\*/@@/g' -e 's/\*/[^\/]*/g' -e 's/@@/.*/g')
  regex="${regex:+$regex|}^${part}\$"
done <<< "$patterns"

echo "paths of $workflow: $regex" >&2
echo "changed files:" >&2
while IFS= read -r file; do echo "  $file"; done <<< "$changed" >&2
# grep: 0 a match, 1 none, anything else an error (run).
status=0
grep -q -E "$regex" <<< "$changed" || status=$?
case "$status" in
  0) echo "run=true" >> "$out" ;;
  1)
    echo "no changed file matches; the workflow's jobs are skipped" >&2
    echo "run=false" >> "$out"
    ;;
  *) run "the paths could not be matched (grep exit $status)" ;;
esac
