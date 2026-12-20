#!/usr/bin/env bash
# Tests merge-gate.sh against a stand-in gh on PATH that answers from
# fixture files (no network, no GitHub). Bash 3.2 compatible.
#
#   tools/ci/test-merge-gate.sh
#
# The stand-in answers `gh api <path>` from $FIX/<key>.<n> (the n-th call
# for that key) or else $FIX/<key>; a file whose first line is FAIL makes
# the call fail like an HTTP 502. Keys: pr, runs-p<page>, suites-p<page>,
# status-p<page>, rules. `gh pr comment` saves the body to $FIX/comment.md,
# `gh pr merge` only logs (or fails when $FIX/merge-fails exists). Every call is logged to $FIX/gh.log.
set -euo pipefail

dir="$(cd "$(dirname "$0")" && pwd)"
script="$dir/merge-gate.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/merge-gate-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
failures=0

head=0123456789abcdef0123456789abcdef01234567
other=fedcba9876543210fedcba9876543210fedcba98
infra_name="Package install (Linux .deb and AppImage on Ubuntu 24.04, .rpm on Fedora)"

mkdir -p "$work/bin"
cat > "$work/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
echo "gh $*" >> "$FIX/gh.log"
if [ "$1" = api ]; then
  path=""
  for a in "$@"; do path="$a"; done
  page=$(printf '%s' "$path" | sed -n 's/.*[?&]page=\([0-9]*\).*/\1/p')
  case "$path" in
    */pulls/[0-9]*) key=pr ;;
    */check-runs\?*) key="runs-p$page" ;;
    */check-suites\?*) key="suites-p$page" ;;
    */status\?*) key="status-p$page" ;;
    */rules/branches/*) key=rules ;;
    *)
      echo "fake gh: unexpected path $path" >&2
      exit 1
      ;;
  esac
  n=$(($(cat "$FIX/.count-$key" 2> /dev/null || echo 0) + 1))
  echo "$n" > "$FIX/.count-$key"
  file="$FIX/$key.$n"
  [ -f "$file" ] || file="$FIX/$key"
  [ -f "$file" ] || {
    echo "fake gh: no fixture $key" >&2
    exit 1
  }
  if [ "$(head -n 1 "$file")" = FAIL ]; then
    echo "gh: HTTP 502: Bad Gateway" >&2
    exit 1
  fi
  cat "$file"
elif [ "$1" = pr ] && [ "$2" = comment ]; then
  while [ "$#" -gt 0 ]; do
    if [ "$1" = --body-file ]; then
      [ -f "$FIX/comment.md" ] || cp "$2" "$FIX/comment.md"
      cat "$2" >> "$FIX/comments.md"
    fi
    shift
  done
elif [ "$1" = pr ] && [ "$2" = merge ]; then
  if [ -f "$FIX/merge-fails" ]; then
    echo "GraphQL: Head branch was modified (mergePullRequest)" >&2
    exit 1
  fi
else
  echo "fake gh: unexpected call $*" >&2
  exit 1
fi
GH
chmod +x "$work/bin/gh"
# No real waiting: the gate's polls and retries only count.
cat > "$work/bin/sleep" <<'SLEEP'
#!/bin/sh
echo "sleep $*" >> "$FIX/gh.log"
SLEEP
chmod +x "$work/bin/sleep"

# A fresh fixture directory with an all-green default: the pull request at
# $head, two required checks and one optional check passed, all suites
# finished, no commit statuses.
setup() {
  FIX="$work/case$((cases = ${cases:-0} + 1))"
  export FIX
  mkdir -p "$FIX"
  pr_at "$head" > "$FIX/pr"
  runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
    "$infra_name|completed|success" > "$FIX/runs-p1"
  suites "completed|success|3" > "$FIX/suites-p1"
  echo '{"total_count":0,"statuses":[]}' > "$FIX/status-p1"
  cat > "$FIX/rules" <<'JSON'
[{"type":"pull_request","parameters":{}},
 {"type":"required_status_checks","parameters":{"strict_required_status_checks_policy":true,
  "required_status_checks":[{"context":"Frontend","integration_id":15368},
                            {"context":"Rust (ubuntu-latest)","integration_id":15368}]}}]
JSON
  printf 'Reviewed by an independent agent: no findings.\n' > "$FIX/evidence.md"
}

pr_at() {
  jq -n --arg sha "$1" '{state:"open",draft:false,head:{sha:$sha},base:{ref:"main"}}'
}

# runs "name|status|conclusion"... [--total N]
runs() {
  local total=""
  local items="[]" spec
  for spec in "$@"; do
    case "$spec" in
      --total=*)
        total="${spec#--total=}"
        continue
        ;;
    esac
    items=$(jq -c --arg s "$spec" '. + [($s | split("|")) as $f
      | {name:$f[0], status:$f[1], conclusion:(if $f[2] == "" then null else $f[2] end),
         app:{id:15368, slug:"github-actions"}, html_url:("https://example.invalid/" + ($f[0]|@uri))}]' <<< "$items")
  done
  jq -c --arg total "$total" '{total_count:(if $total == "" then length else ($total|tonumber) end), check_runs:.}' <<< "$items"
}

# suites "status|conclusion|runs"...
suites() {
  local items="[]" spec
  for spec in "$@"; do
    items=$(jq -c --arg s "$spec" '. + [($s | split("|")) as $f
      | {id:(length + 1), status:$f[0], conclusion:(if $f[1] == "" then null else $f[1] end),
         latest_check_runs_count:($f[2]|tonumber), app:{id:15368, slug:"github-actions"}}]' <<< "$items")
  done
  jq -c '{total_count:length, check_suites:.}' <<< "$items"
}

# gate <expected exit> <label> <args>...: runs the gate (with the stand-in
# gh, no real waiting) and checks its exit status; output in $FIX/out.
gate() {
  local expected="$1" label="$2" status=0
  shift 2
  PATH="$work/bin:$PATH" GATE_POLL_SECONDS="${POLL:-0}" GATE_RETRY_SECONDS=0 \
    "$BASH" "$script" "$@" > "$FIX/out" 2>&1 || status=$?
  if [ "$status" = "$expected" ]; then
    echo "ok   $label"
  else
    echo "FAIL $label: exit $status, expected $expected"
    sed 's/^/     /' "$FIX/out"
    failures=$((failures + 1))
  fi
}

# expect_log yes|no <label> <fixed string in gh.log>
expect_log() {
  local want="$1" label="$2" text="$3" has=no
  if grep -qF -- "$text" "$FIX/gh.log" 2> /dev/null; then has=yes; fi
  if [ "$has" = "$want" ]; then
    echo "ok   $label"
  else
    echo "FAIL $label: '$text' in the gh log: $has, expected $want"
    failures=$((failures + 1))
  fi
}

# expect_in <file> <label> <fixed string>
expect_in() {
  if grep -qF -- "$3" "$1" 2> /dev/null; then
    echo "ok   $2"
  else
    echo "FAIL $2: '$3' not in $(basename "$1")"
    sed 's/^/     /' "$1" 2> /dev/null || true
    failures=$((failures + 1))
  fi
}

merge_call="gh pr merge 7 --repo o/r --squash --match-head-commit $head"
m=(7 --head "$head" --repo o/r)

# All green: recorded, then merged at the reviewed commit only.
setup
gate 0 "all green: merged" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_log yes "all green: merge with --match-head-commit" "$merge_call"
expect_in "$FIX/comment.md" "all green: the record names the head" "$head"
expect_in "$FIX/comment.md" "all green: the record has the evidence" "Reviewed by an independent agent"
expect_in "$FIX/comment.md" "all green: the record has the table" "| ok | success | yes | \`Frontend\` \`https://example.invalid/Frontend\` |"
expect_in "$FIX/comment.md" "all green: no allowed failures" "Allowed infrastructure failures: none"
expect_in "$FIX/comment.md" "all green: the record says requested, not merged" "Merge requested with \`--match-head-commit $head\`"

# Dry run: same verdict, nothing posted or merged.
setup
gate 0 "dry run: mergeable" "${m[@]}"
expect_log no "dry run: no merge" "pr merge"
expect_log no "dry run: no comment" "pr comment"

# One optional (not required) check failed: blocked.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|completed|failure" > "$FIX/runs-p1"
gate 1 "optional failure: blocked" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_log no "optional failure: no merge" "pr merge"
expect_log no "optional failure: no record" "pr comment"
expect_in "$FIX/out" "optional failure: the table shows it" "| BLOCKS | failure | no | \`$infra_name\`"

# The same, classified as an infrastructure failure: merged and recorded.
reason="Docker Hub HTTP 502 pulling fedora:42, https://github.com/o/r/actions/runs/1/job/2"
gate 0 "allowed infrastructure failure: merged" "${m[@]}" --merge --evidence-file "$FIX/evidence.md" \
  --allow-infra "$infra_name=$reason"
expect_log yes "allowed infrastructure failure: merge call" "$merge_call"
expect_in "$FIX/comment.md" "allowed infrastructure failure: recorded with its reason" "- \`$infra_name\`: \`$reason\`"
expect_in "$FIX/comment.md" "allowed infrastructure failure: marked in the table" "| ALLOWED (infrastructure) | failure | no |"

# An allowance needs a reason with a link to its evidence.
setup
gate 2 "allowance without a reason: usage error" "${m[@]}" --allow-infra "$infra_name="
gate 2 "allowance without an evidence link: usage error" "${m[@]}" --allow-infra "$infra_name=Docker Hub was down"

# A required check cannot be allowed.
setup
runs "Frontend|completed|failure" "Rust (ubuntu-latest)|completed|success" > "$FIX/runs-p1"
gate 1 "required failure with an allowance: blocked" "${m[@]}" --merge --evidence-file "$FIX/evidence.md" \
  --allow-infra "Frontend=runner lost, https://example.invalid/log"
expect_log no "required failure with an allowance: no merge" "pr merge"

# Pending until the time runs out: blocked, never success.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|in_progress|" > "$FIX/runs-p1"
POLL=30 gate 1 "pending, then timeout: blocked" "${m[@]}" --wait 1 --merge --evidence-file "$FIX/evidence.md"
expect_in "$FIX/out" "pending, then timeout: says timed out" "not mergeable: timed out"
expect_log no "pending, then timeout: no merge" "pr merge"
expect_in "$FIX/.count-runs-p1" "pending, then timeout: looked three times (now, +30 s, +60 s)" "3"

# Pending, then finished green within the time: merged.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|queued|" "$infra_name|completed|success" > "$FIX/runs-p1.1"
gate 0 "pending, then green: merged" "${m[@]}" --wait 5 --merge --evidence-file "$FIX/evidence.md"
expect_log yes "pending, then green: merge call" "$merge_call"

# A workflow between two dependent jobs: every run finished, its suite not.
setup
suites "in_progress||3" > "$FIX/suites-p1"
gate 1 "unfinished check suite: not success" "${m[@]}"
expect_in "$FIX/out" "unfinished check suite: timed out" "not mergeable: timed out"

# A workflow that failed to start: a finished suite without runs.
setup
suites "completed|success|3" "completed|startup_failure|0" > "$FIX/suites-p1"
gate 1 "suite that failed to start: blocked" "${m[@]}"

# The head moved: blocked before anything else.
setup
pr_at "$other" > "$FIX/pr"
gate 1 "head changed: blocked" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_in "$FIX/out" "head changed: says so" "the head of #7 is $other"
expect_log no "head changed: no merge" "pr merge"

# The head moved after the record was posted: blocked, not merged.
setup
pr_at "$head" > "$FIX/pr.1"
pr_at "$other" > "$FIX/pr"
gate 1 "head changed before the merge: blocked" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_log no "head changed before the merge: no merge" "pr merge"
expect_in "$FIX/comments.md" "head changed before the merge: follow-up posted" "Merge gate: merge not performed: the head of #7 is $other"

# gh pr merge itself fails after the record: a follow-up, exit 1.
setup
touch "$FIX/merge-fails"
gate 1 "merge refused by GitHub: not success" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_in "$FIX/comments.md" "merge refused by GitHub: follow-up posted" "Merge gate: merge not performed: gh pr merge failed"

# A check that changed after the record: a follow-up, no merge.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|completed|success" > "$FIX/runs-p1.1"
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|in_progress|" > "$FIX/runs-p1"
gate 1 "check rerun after the record: blocked" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_log no "check rerun after the record: no merge" "pr merge"
expect_in "$FIX/comments.md" "check rerun after the record: follow-up posted" "Merge gate: merge not performed: the checks changed"

# A closed or draft pull request.
setup
jq '.state = "closed"' "$FIX/pr" > "$FIX/pr.tmp" && mv "$FIX/pr.tmp" "$FIX/pr"
gate 1 "closed pull request: blocked" "${m[@]}"

# A transient API error, then a good answer: proceeds.
setup
echo FAIL > "$FIX/runs-p1.1"
gate 0 "transient API error: proceeds" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_log yes "transient API error: merged" "$merge_call"

# A persistent API error: blocked after three attempts.
setup
echo FAIL > "$FIX/runs-p1"
gate 1 "persistent API error: blocked" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_log no "persistent API error: no merge" "pr merge"
expect_in "$FIX/.count-runs-p1" "persistent API error: three attempts" "3"

# An answer that is not the expected JSON counts as an error.
setup
echo '<html>Unicorn!</html>' > "$FIX/rules"
gate 1 "unparseable answer: blocked" "${m[@]}"

# A required check that has not reported: waited for, then blocked.
setup
runs "Frontend|completed|success" "$infra_name|completed|success" > "$FIX/runs-p1"
POLL=60 gate 1 "required check missing: blocked" "${m[@]}" --wait 2
expect_in "$FIX/out" "required check missing: timed out" "not mergeable: timed out"
expect_in "$FIX/out" "required check missing: listed as missing" "| WAITING | missing | yes | \`Rust (ubuntu-latest)\` |"
expect_in "$FIX/.count-runs-p1" "required check missing: waited (three looks)" "3"

# A required check of the same name from another app does not count.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" > "$FIX/runs-p1"
jq -c '.check_runs[1].app.id = 999' "$FIX/runs-p1" > "$FIX/runs.tmp" && mv "$FIX/runs.tmp" "$FIX/runs-p1"
gate 1 "required check from another app: missing" "${m[@]}"

# Unknown conclusions and statuses: blocked.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|completed|something_new" > "$FIX/runs-p1"
gate 1 "unknown conclusion: blocked" "${m[@]}" \
  --allow-infra "Frontend=not used, https://example.invalid/log"
expect_in "$FIX/out" "unknown conclusion: in the table" "| BLOCKS | unknown | no |"
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|sleeping|" > "$FIX/runs-p1"
gate 1 "unknown status: blocked" "${m[@]}"
for c in cancelled timed_out action_required startup_failure stale; do
  setup
  runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
    "$infra_name|completed|$c" > "$FIX/runs-p1"
  gate 1 "optional $c: blocked" "${m[@]}"
done

# Skipped and neutral: listed; a required one blocks.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|completed|skipped" "Lint|completed|neutral" > "$FIX/runs-p1"
gate 0 "optional skipped and neutral: mergeable" "${m[@]}"
expect_in "$FIX/out" "optional skipped: listed" "| ok (listed) | skipped | no |"
setup
runs "Frontend|completed|skipped" "Rust (ubuntu-latest)|completed|success" > "$FIX/runs-p1"
gate 1 "required skipped: blocked" "${m[@]}"

# Nothing has reported at all, and the rules require nothing: not a pass.
setup
echo '{"total_count":0,"check_runs":[]}' > "$FIX/runs-p1"
echo '{"total_count":0,"check_suites":[]}' > "$FIX/suites-p1"
echo '[]' > "$FIX/rules"
POLL=60 gate 1 "nothing reported, no rules: blocked" "${m[@]}" --wait 1 --merge --evidence-file "$FIX/evidence.md"
expect_in "$FIX/out" "nothing reported, no rules: timed out" "not mergeable: timed out"
expect_in "$FIX/out" "nothing reported, no rules: says so" "(no check run or commit status has reported)"
expect_log no "nothing reported, no rules: no merge" "pr merge"
# A commit status alone is a report.
echo '{"total_count":1,"statuses":[{"context":"ci/external","state":"success"}]}' > "$FIX/status-p1"
gate 0 "only a commit status reported, no rules: mergeable" "${m[@]}"

# An allowance covers failure, timed_out, cancelled and startup_failure only.
for c in failure timed_out cancelled startup_failure; do
  setup
  runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
    "$infra_name|completed|$c" > "$FIX/runs-p1"
  gate 0 "allowance on optional $c: allowed" "${m[@]}" \
    --allow-infra "$infra_name=outage, https://example.invalid/log"
done
for c in action_required stale something_new; do
  setup
  runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
    "$infra_name|completed|$c" > "$FIX/runs-p1"
  gate 1 "allowance on optional $c: blocked" "${m[@]}" \
    --allow-infra "$infra_name=outage, https://example.invalid/log"
done
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|completed|" > "$FIX/runs-p1"
gate 1 "allowance on a completed run without a conclusion: blocked" "${m[@]}" \
  --allow-infra "$infra_name=outage, https://example.invalid/log"
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "$infra_name|in_progress|" > "$FIX/runs-p1"
gate 1 "allowance on a pending check: still waited for, timed out" "${m[@]}" \
  --allow-infra "$infra_name=outage, https://example.invalid/log"
expect_in "$FIX/out" "allowance on a pending check: timed out" "not mergeable: timed out"
setup
echo '{"total_count":1,"statuses":[{"context":"ci/external","state":"error"}]}' > "$FIX/status-p1"
gate 1 "allowance on a commit status error: blocked" "${m[@]}" \
  --allow-infra "ci/external=outage, https://example.invalid/log"

# Required commit statuses (no app; empty fields must not shift the row).
setup
jq '.[1].parameters.required_status_checks += [{"context":"ci/external"}]' "$FIX/rules" > "$FIX/rules.tmp" \
  && mv "$FIX/rules.tmp" "$FIX/rules"
echo '{"total_count":1,"statuses":[{"context":"ci/external","state":"success","target_url":"https://example.invalid/s"}]}' > "$FIX/status-p1"
gate 0 "required commit status success: mergeable" "${m[@]}"
expect_in "$FIX/out" "required commit status success: named in the table" "| ok | success | yes | \`ci/external\` \`https://example.invalid/s\` |"
echo '{"total_count":1,"statuses":[{"context":"ci/external","state":"success"}]}' > "$FIX/status-p1"
gate 0 "required commit status without a link: mergeable" "${m[@]}"
echo '{"total_count":1,"statuses":[{"context":"ci/external","state":"failure","target_url":"https://example.invalid/s"}]}' > "$FIX/status-p1"
gate 1 "required commit status failure: blocked" "${m[@]}" \
  --allow-infra "ci/external=outage, https://example.invalid/s"
expect_in "$FIX/out" "required commit status failure: in the table" "| BLOCKS | failure | yes | \`ci/external\`"

# Names and links cannot render as links or mentions in the record.
setup
runs "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  'Evil `@someone](https://x.invalid)|completed|skipped' > "$FIX/runs-p1"
gate 0 "markdown in a check name: merged" "${m[@]}" --merge --evidence-file "$FIX/evidence.md"
expect_in "$FIX/comment.md" "markdown in a check name: a code span" "| \`Evil '@someone](https://x.invalid)\` "

# Branch rules: a full page could hide more.
setup
jq -c '[range(100) | {type:"deletion"}]' -n > "$FIX/rules"
gate 1 "100 branch rules: blocked" "${m[@]}"
expect_log yes "branch rules: read with per_page=100" "rules/branches/main?per_page=100"

# Commit statuses count too.
setup
echo '{"total_count":1,"statuses":[{"context":"ci/external","state":"error","target_url":"https://example.invalid/s"}]}' > "$FIX/status-p1"
gate 1 "commit status error: blocked" "${m[@]}"
setup
echo '{"total_count":1,"statuses":[{"context":"ci/external","state":"pending"}]}' > "$FIX/status-p1"
gate 1 "commit status pending: timed out" "${m[@]}"

# Pagination: a failure on the second page is seen.
setup
specs=()
i=0
while [ "$i" -lt 100 ]; do
  specs+=("Job $i|completed|success")
  i=$((i + 1))
done
runs --total=103 "${specs[@]}" > "$FIX/runs-p1"
runs --total=103 "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" \
  "Job 100|completed|failure" > "$FIX/runs-p2"
gate 1 "failure on the second page: blocked" "${m[@]}"
expect_in "$FIX/out" "failure on the second page: in the table" "| BLOCKS | failure | no | \`Job 100\` "
# Fewer entries than announced: an incomplete answer.
runs --total=104 "Frontend|completed|success" "Rust (ubuntu-latest)|completed|success" > "$FIX/runs-p2"
echo '{"total_count":104,"check_runs":[]}' > "$FIX/runs-p3"
gate 1 "incomplete pagination: blocked" "${m[@]}"

# Usage errors.
setup
gate 2 "--merge without evidence: usage error" "${m[@]}" --merge
gate 2 "short head: usage error" 7 --head abc123 --repo o/r
gate 2 "no pull request: usage error" --head "$head" --repo o/r
gate 2 "--wait not a number: usage error" "${m[@]}" --wait 1.5
GATE_API_ATTEMPTS=0 gate 2 "GATE_API_ATTEMPTS=0: usage error" "${m[@]}"
GATE_API_ATTEMPTS=abc gate 2 "GATE_API_ATTEMPTS=abc: usage error" "${m[@]}"
POLL=-1 gate 2 "GATE_POLL_SECONDS=-1: usage error" "${m[@]}"
GATE_API_ATTEMPTS=08 gate 0 "GATE_API_ATTEMPTS=08: decimal" "${m[@]}"

if [ "$failures" -gt 0 ]; then
  echo "$failures failure(s)"
  exit 1
fi
echo "all merge gate tests passed"
