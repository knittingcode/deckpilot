#!/usr/bin/env bash
# The maintainer's merge path for pull requests into main: merges only when
# EVERY check of the pull request's head commit has passed, not only the
# required ones, and only that exact commit (docs/development.md,
# "Maintainer workflow").
#
#   tools/ci/merge-gate.sh <pr> --head <sha> [--repo owner/name]
#       [--wait <minutes>] [--allow-infra '<check name>=<reason>']...
#       [--evidence-file <file.md>] [--merge]
#
# What it reads (gh api, the maintainer's own credentials):
# - the pull request: open, not a draft, its head commit equal to --head;
# - every check run of the head commit (all check suites, every app,
#   paginated; the latest run of each name per suite), every check suite
#   (one that has not completed is still running: a workflow between two
#   dependent jobs, or one whose jobs have not started yet), and every
#   commit status;
# - the required status checks of the base branch's rules (rulesets only:
#   classic branch protection is not read; main has none, and GitHub still
#   enforces classic required checks at merge). A required check
#   that has not reported yet counts as missing, i.e. pending.
#
# Each check is classified: success, neutral, skipped, pending (queued,
# in_progress, waiting, requested, pending, expected), missing, or blocking
# (failure, timed_out, cancelled, action_required, startup_failure, stale,
# a commit status error, and anything unknown or unparseable).
#
# The verdict:
# - success: fine. neutral and skipped: fine and listed, except for a
#   required check: the required checks of this repository never skip
#   (their workflows have no job-level conditions; plugins-agent.yml skips
#   steps and reports success), so a skipped or neutral required check means
#   something changed and blocks.
# - pending or missing: waited for, polling every GATE_POLL_SECONDS (60),
#   at most --wait minutes (default 0: no waiting). Running out of time is
#   "not mergeable: timed out", never success. A head on which no check
#   run and no commit status has reported at all counts as missing too,
#   even when the rules require nothing.
# - blocking: not mergeable, unless the check is not required and is named
#   by --allow-infra with a reason that names the infrastructure cause and
#   links its evidence (an https:// URL, e.g. the failing job's log), and
#   only when its conclusion is failure, timed_out, cancelled or
#   startup_failure (never action_required, stale, error or unknown). Only
#   for infrastructure failures (registry or mirror outages, runner loss),
#   never for code or test failures. An allowed check is printed and, with
#   --merge, recorded in the pull request.
#
# Every API call (the branch rules with per_page=100, refused when a full
# page could hide more) is tried GATE_API_ATTEMPTS times (3), with
# GATE_RETRY_SECONDS (5) times the attempt number between tries; a call that
# still fails, or an answer that is not the expected JSON, ends the gate
# with "not mergeable" (fail closed).
#
# Without --merge: a dry run that prints the verdict table. With --merge
# (requires --evidence-file, the review evidence): posts a comment with the
# verdict table, the head commit, the allowed infrastructure failures and
# their reasons and the evidence, then checks the pull request and every
# check of its head once more and squash-merges with --match-head-commit,
# so GitHub itself refuses the merge if the head moved in between. If the
# merge is not performed after the record was posted, a follow-up comment
# says why (best effort). Check names, links and reasons appear in the
# record as code spans, so they cannot render as links or mentions.
#
# Exit status: 0 mergeable (dry run) or merged; 1 not mergeable or an
# error; 2 usage.
#
# Bash 3.2 compatible (macOS /bin/bash). Needs gh and jq.
set -euo pipefail

usage() {
  sed -n '7,9p' "$0" | sed 's/^# \{0,1\}//' >&2
  exit 2
}
die() {
  echo "merge-gate: $*" >&2
  exit 1
}
# After the record is posted, a refusal is also posted (best effort), so
# the record never stands alone for a merge that did not happen.
recorded=false
not_mergeable() {
  echo "not mergeable: $*" >&2
  if [ "$recorded" = true ]; then
    recorded=false
    printf 'Merge gate: merge not performed: %s\n' "$*" > "$work/refusal.md" \
      && gh pr comment "$pr" --repo "$repo" --body-file "$work/refusal.md" > /dev/null \
      || echo "merge-gate: the follow-up comment could not be posted" >&2
  fi
  exit 1
}

pr=""
head=""
repo=""
wait_minutes=0
merge=false
evidence_file=""
allow_names=()
allow_reasons=()

[ "$#" -gt 0 ] || usage
while [ "$#" -gt 0 ]; do
  case "$1" in
    --head)
      [ "$#" -ge 2 ] || usage
      head="$2"
      shift 2
      ;;
    --repo)
      [ "$#" -ge 2 ] || usage
      repo="$2"
      shift 2
      ;;
    --wait)
      [ "$#" -ge 2 ] || usage
      wait_minutes="$2"
      shift 2
      ;;
    --allow-infra)
      [ "$#" -ge 2 ] || usage
      case "$2" in
        *=*) ;;
        *)
          echo "merge-gate: --allow-infra needs '<check name>=<reason>'" >&2
          exit 2
          ;;
      esac
      name="${2%%=*}"
      reason="${2#*=}"
      # Trimmed of surrounding blanks; both must remain.
      name="$(printf '%s' "$name" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
      reason="$(printf '%s' "$reason" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
      if [ -z "$name" ] || [ -z "$reason" ]; then
        echo "merge-gate: --allow-infra needs a check name and a non-empty reason" >&2
        exit 2
      fi
      case "$reason" in
        *https://*) ;;
        *)
          echo "merge-gate: --allow-infra '$name': the reason must link its evidence (https://...)" >&2
          exit 2
          ;;
      esac
      allow_names+=("$name")
      allow_reasons+=("$reason")
      shift 2
      ;;
    --evidence-file)
      [ "$#" -ge 2 ] || usage
      evidence_file="$2"
      shift 2
      ;;
    --merge)
      merge=true
      shift
      ;;
    -h | --help) usage ;;
    -*)
      echo "merge-gate: unknown option $1" >&2
      usage
      ;;
    *)
      [ -z "$pr" ] || usage
      pr="$1"
      shift
      ;;
  esac
done

case "$pr" in
  '' | *[!0-9]*)
    echo "merge-gate: the pull request must be a number" >&2
    exit 2
    ;;
esac
if ! printf '%s' "$head" | grep -Eq '^[0-9a-f]{40}$'; then
  echo "merge-gate: --head must be the full 40-character commit SHA" >&2
  exit 2
fi
case "$wait_minutes" in
  '' | *[!0-9]*)
    echo "merge-gate: --wait takes whole minutes" >&2
    exit 2
    ;;
esac
[ "${#wait_minutes}" -le 4 ] || {
  echo "merge-gate: --wait takes at most 9999 minutes" >&2
  exit 2
}
wait_minutes=$((10#$wait_minutes))
if [ "$merge" = true ]; then
  [ -n "$evidence_file" ] || {
    echo "merge-gate: --merge requires --evidence-file (the review evidence)" >&2
    exit 2
  }
fi
if [ -n "$evidence_file" ]; then
  [ -f "$evidence_file" ] && [ -s "$evidence_file" ] || {
    echo "merge-gate: the evidence file $evidence_file is missing or empty" >&2
    exit 2
  }
fi

command -v gh > /dev/null || die "gh is not installed"
command -v jq > /dev/null || die "jq is not installed"

attempts="${GATE_API_ATTEMPTS:-3}"
retry_seconds="${GATE_RETRY_SECONDS:-5}"
poll_seconds="${GATE_POLL_SECONDS:-60}"
# number <name> <value> <minimum>: a whole number of at most 6 digits.
number() {
  case "$2" in
    '' | *[!0-9]*)
      echo "merge-gate: $1 must be a whole number, not '$2'" >&2
      exit 2
      ;;
  esac
  if [ "${#2}" -gt 6 ] || [ "$2" -lt "$3" ]; then
    echo "merge-gate: $1 must be a whole number from $3 to 999999, not '$2'" >&2
    exit 2
  fi
}
number GATE_API_ATTEMPTS "$attempts" 1
number GATE_RETRY_SECONDS "$retry_seconds" 0
number GATE_POLL_SECONDS "$poll_seconds" 0
# Decimal, also with leading zeros (08 is not octal here).
attempts=$((10#$attempts))
retry_seconds=$((10#$retry_seconds))
poll_seconds=$((10#$poll_seconds))
# The field separator of the row files: the ASCII unit separator, not a
# tab, which `read` would merge with an empty neighbouring field.
us=$(printf '\037')

work=$(mktemp -d "${TMPDIR:-/tmp}/merge-gate.XXXXXX")
trap 'rm -rf "$work"' EXIT

# api <path> <out file> <jq check>: GET with bounded retries; the answer
# must be JSON that satisfies the check, else the call counts as failed.
api() {
  local path="$1" out="$2" check="$3" n=1
  while :; do
    if gh api -H "Accept: application/vnd.github+json" "$path" > "$out" 2> "$work/api.err" \
      && jq -e "$check" "$out" > /dev/null 2>&1; then
      return 0
    fi
    if [ "$n" -ge "$attempts" ]; then
      echo "merge-gate: GET $path failed $n times: $(head -c 300 "$work/api.err" | tr '\n' ' ')" >&2
      return 1
    fi
    sleep $((retry_seconds * n))
    n=$((n + 1))
  done
}

if [ -z "$repo" ]; then
  repo="$(gh repo view --json nameWithOwner -q .nameWithOwner)" || die "no --repo and no repository here"
fi
case "$repo" in
  */*) ;;
  *)
    echo "merge-gate: --repo must be owner/name" >&2
    exit 2
    ;;
esac

# check_pr: the pull request is open, not a draft, and at --head. Sets base.
base=""
check_pr() {
  api "repos/$repo/pulls/$pr" "$work/pr.json" \
    '(.state|type=="string") and (.head.sha|type=="string") and (.base.ref|type=="string")' \
    || not_mergeable "the pull request could not be read"
  local state draft sha
  state=$(jq -r '.state' "$work/pr.json")
  draft=$(jq -r '.draft // false' "$work/pr.json")
  sha=$(jq -r '.head.sha' "$work/pr.json")
  base=$(jq -r '.base.ref' "$work/pr.json")
  [ "$state" = open ] || not_mergeable "pull request #$pr is $state"
  [ "$draft" = false ] || not_mergeable "pull request #$pr is a draft"
  [ "$sha" = "$head" ] || not_mergeable "the head of #$pr is $sha, not $head (re-review the new commits)"
}

# fetch_pages <path without query> <array key> <out file>: every page of a
# paginated list (per_page=100) into one JSON array, checking the count
# against total_count.
fetch_pages() {
  local path="$1" key="$2" out="$3" page=1 total got
  echo '[]' > "$out"
  while :; do
    api "$path?per_page=100&page=$page" "$work/page.json" \
      "(.total_count|type==\"number\") and (.$key|type==\"array\")" || return 1
    jq -s ".[0] + .[1].$key" "$out" "$work/page.json" > "$work/acc.json" && mv "$work/acc.json" "$out"
    total=$(jq '.total_count' "$work/page.json")
    got=$(jq 'length' "$out")
    if [ "$got" -ge "$total" ] || [ "$(jq ".$key|length" "$work/page.json")" -eq 0 ]; then
      break
    fi
    page=$((page + 1))
    [ "$page" -le 50 ] || {
      echo "merge-gate: $path: more than 50 pages" >&2
      return 1
    }
  done
  # Fewer than announced: an incomplete answer, not a complete one.
  [ "$got" -ge "$total" ] || {
    echo "merge-gate: $path: $got of $total entries" >&2
    return 1
  }
}

# evaluate: reads every check of the head and writes $work/rows.tsv
# (verdict, class, required, kind, name, link), sorted. Sets the counters.
blocked=0
pending=0
allowed_used=""
evaluate() {
  fetch_pages "repos/$repo/commits/$head/check-runs" check_runs "$work/runs.json" \
    || not_mergeable "the check runs could not be read"
  fetch_pages "repos/$repo/commits/$head/check-suites" check_suites "$work/suites.json" \
    || not_mergeable "the check suites could not be read"
  fetch_pages "repos/$repo/commits/$head/status" statuses "$work/statuses.json" \
    || not_mergeable "the commit statuses could not be read"
  api "repos/$repo/rules/branches/$base?per_page=100" "$work/rules.json" 'type=="array"' \
    || not_mergeable "the rules of $base could not be read"
  # A full page could hide more rules: not a complete answer.
  [ "$(jq 'length' "$work/rules.json")" -lt 100 ] \
    || not_mergeable "the rules of $base have 100 or more entries (more than one page)"

  # One row per check: kind, class, app id, name, link.
  jq -r -n \
    --slurpfile runs "$work/runs.json" \
    --slurpfile suites "$work/suites.json" \
    --slurpfile statuses "$work/statuses.json" '
    def run_class:
      if .status == "completed" then
        (.conclusion // "") as $c
        | if ($c | IN("success","neutral","skipped","cancelled","failure","timed_out",
                      "action_required","startup_failure","stale")) then $c else "unknown" end
      elif (.status // "" | IN("queued","in_progress","waiting","requested","pending")) then "pending"
      else "unknown" end;
    def clean: tostring | gsub("[\t\n\r\u001f]"; " ");
    ($runs[0][] | ["check", run_class, (.app.id // "" | tostring), (.name // "?" | clean),
                   (.html_url // .details_url // "" | clean)]),
    ($suites[0][]
      | if .status != "completed" then
          ["suite", (if (.status // "" | IN("queued","in_progress","waiting","requested","pending"))
                     then "pending" else "unknown" end),
           (.app.id // "" | tostring),
           ("check suite " + (.app.slug // "?" | clean) + " #" + (.id | tostring)), ""]
        elif (.latest_check_runs_count // 0) == 0 then
          # A finished suite without runs (a workflow that failed to start):
          # its own conclusion.
          ["suite", run_class, (.app.id // "" | tostring),
           ("check suite " + (.app.slug // "?" | clean) + " #" + (.id | tostring)), ""]
        else empty end),
    ($statuses[0][] | ["status",
        (.state as $s | if $s == "success" then "success" elif $s == "pending" then "pending"
         elif $s == "failure" then "failure" elif $s == "error" then "error" else "unknown" end),
        "", (.context // "?" | clean), (.target_url // "" | clean)])
    | map(tostring | gsub("\u001f"; " ")) | join("\u001f")' > "$work/checks.tsv" || not_mergeable "the checks could not be parsed"

  # The required status checks of the branch's rules: context and app.
  jq -r '.[] | select(.type == "required_status_checks")
         | .parameters.required_status_checks[]
         | [(.context | gsub("[\t\n\r\u001f]"; " ")), (.integration_id // "" | tostring)]
         | join("\u001f")' \
    "$work/rules.json" > "$work/required.tsv" || not_mergeable "the branch rules could not be parsed"

  : > "$work/rows.tsv"
  blocked=0
  pending=0
  allowed_used=""
  local kind class app name link required verdict i ctx int found
  # Rows of the checks that reported.
  while IFS="$us" read -r kind class app name link; do
    [ -n "$kind" ] || continue
    required=no
    while IFS="$us" read -r ctx int; do
      [ -n "$ctx" ] || continue
      if [ "$ctx" = "$name" ] && { [ "$kind" = status ] || [ -z "$int" ] || [ "$int" = "$app" ]; }; then
        [ "$kind" = suite ] || required=yes
      fi
    done < "$work/required.tsv"
    verdict=$(classify "$class" "$required" "$name")
    printf '%s\037%s\037%s\037%s\037%s\037%s\n' "$verdict" "$class" "$required" "$kind" "$name" "$link" >> "$work/rows.tsv"
  done < "$work/checks.tsv"
  # Nothing at all has reported (no check run, no commit status): not a
  # pass, even when the rules require nothing. Waited for like a missing
  # check, so a commit whose workflows have not started yet times out.
  if ! cut -d "$us" -f 1 "$work/checks.tsv" | grep -qE '^(check|status)$'; then
    printf 'wait\037missing\037no\037none\037(no check run or commit status has reported)\037\n' >> "$work/rows.tsv"
  fi
  # Required checks that have not reported at all.
  while IFS="$us" read -r ctx int; do
    [ -n "$ctx" ] || continue
    found=no
    while IFS="$us" read -r kind class app name link; do
      if [ "$kind" != suite ] && [ "$name" = "$ctx" ] \
        && { [ "$kind" = status ] || [ -z "$int" ] || [ "$int" = "$app" ]; }; then
        found=yes
      fi
    done < "$work/checks.tsv"
    if [ "$found" = no ]; then
      printf 'wait\037missing\037yes\037required\037%s\037\n' "$ctx" >> "$work/rows.tsv"
    fi
  done < "$work/required.tsv"

  while IFS="$us" read -r verdict class required kind name link; do
    case "$verdict" in
      block) blocked=$((blocked + 1)) ;;
      wait) pending=$((pending + 1)) ;;
      allowed)
        i=0
        while [ "$i" -lt "${#allow_names[@]}" ]; do
          if [ "${allow_names[$i]}" = "$name" ]; then
            case "$(printf '\n%s\n' "$allowed_used")" in
              *"$(printf '\n%s\n' "$i")"*) ;;
              *) allowed_used="$allowed_used$(printf '\n%s' "$i")" ;;
            esac
          fi
          i=$((i + 1))
        done
        ;;
    esac
  done < "$work/rows.tsv"
  sort -t "$us" -k1,1 -k5,5 "$work/rows.tsv" > "$work/sorted.tsv"
  mv "$work/sorted.tsv" "$work/rows.tsv"
}

# classify <class> <required> <name>: ok, listed, wait, allowed or block.
classify() {
  local class="$1" required="$2" name="$3" i
  case "$class" in
    success) echo ok ;;
    neutral | skipped)
      if [ "$required" = yes ]; then echo block; else echo listed; fi
      ;;
    pending | missing) echo wait ;;
    failure | timed_out | cancelled | startup_failure)
      # Only these can be infrastructure failures, and only on an optional
      # check.
      if [ "$required" = no ]; then
        i=0
        while [ "$i" -lt "${#allow_names[@]}" ]; do
          if [ "${allow_names[$i]}" = "$name" ]; then
            echo allowed
            return
          fi
          i=$((i + 1))
        done
      fi
      echo block
      ;;
    *)
      # action_required, stale, a status error, unknown: never allowed.
      echo block
      ;;
  esac
}

# code <text>: a Markdown code span for a table cell, so that a check name,
# context, link or reason cannot render as a link or mention anyone:
# backticks become ', pipes are escaped.
code() {
  printf "\`%s\`" "$(printf '%s' "$1" | tr '`' "'" | sed 's/|/\\|/g')"
}

# table: the verdict table as Markdown.
table() {
  echo "| Verdict | Result | Required | Check |"
  echo "| --- | --- | --- | --- |"
  local verdict class required kind name link label
  while IFS="$us" read -r verdict class required kind name link; do
    case "$verdict" in
      ok) label="ok" ;;
      listed) label="ok (listed)" ;;
      wait) label="WAITING" ;;
      allowed) label="ALLOWED (infrastructure)" ;;
      *) label="BLOCKS" ;;
    esac
    if [ -n "$link" ]; then
      echo "| $label | $class | $required | $(code "$name") $(code "$link") |"
    else
      echo "| $label | $class | $required | $(code "$name") |"
    fi
  done < "$work/rows.tsv"
}

allowed_list() {
  local i
  printf '%s\n' "$allowed_used" | while IFS= read -r i; do
    [ -n "$i" ] || continue
    printf -- '- %s: %s\n' "$(code "${allow_names[$i]}")" "$(code "${allow_reasons[$i]}")"
  done
}

warn_unused_allowances() {
  local i=0
  while [ "$i" -lt "${#allow_names[@]}" ]; do
    case "$(printf '\n%s\n' "$allowed_used")" in
      *"$(printf '\n%s\n' "$i")"*) ;;
      *) echo "merge-gate: --allow-infra '${allow_names[$i]}' matches no failed optional check; not recorded" >&2 ;;
    esac
    i=$((i + 1))
  done
}

# Waits, bounded, until nothing is pending or something blocks.
check_pr
max_polls=$(((wait_minutes * 60 + poll_seconds - 1) / (poll_seconds > 0 ? poll_seconds : 1)))
deadline=$(($(date +%s) + wait_minutes * 60))
polls=0
while :; do
  evaluate
  if [ "$blocked" -gt 0 ]; then
    table
    not_mergeable "$blocked check(s) block (see the table)"
  fi
  [ "$pending" -gt 0 ] || break
  if [ "$polls" -ge "$max_polls" ] || [ "$(date +%s)" -ge "$deadline" ]; then
    table
    not_mergeable "timed out after $wait_minutes minute(s) with $pending check(s) pending or missing"
  fi
  echo "merge-gate: $pending check(s) pending or missing; next look in ${poll_seconds}s" >&2
  sleep "$poll_seconds"
  polls=$((polls + 1))
  check_pr
done

table
warn_unused_allowances
if [ -n "$allowed_used" ]; then
  echo
  echo "Allowed infrastructure failures:"
  allowed_list
fi

if [ "$merge" != true ]; then
  echo
  echo "mergeable: #$pr at $head (dry run; --merge to record and merge)"
  exit 0
fi

# The record, posted before merging so that no merge happens without it.
{
  echo "### Merge gate"
  echo
  echo "Head commit: \`$head\`. Merge requested with \`--match-head-commit $head\`;"
  echo "if the merge is not performed, a follow-up comment says why."
  echo
  echo "Every check run, check suite and commit status of the head commit:"
  echo
  table
  echo
  if [ -n "$allowed_used" ]; then
    echo "Allowed infrastructure failures (not code or test failures):"
    echo
    allowed_list
  else
    echo "Allowed infrastructure failures: none"
  fi
  echo
  echo "#### Review evidence"
  echo
  cat "$evidence_file"
} > "$work/comment.md"
[ "$(wc -c < "$work/comment.md")" -le 60000 ] || not_mergeable "the record is longer than 60000 bytes; shorten the evidence file"
gh pr comment "$pr" --repo "$repo" --body-file "$work/comment.md" > /dev/null \
  || not_mergeable "the record could not be posted"
recorded=true

# Once more, immediately before merging: the head and every check.
check_pr
evaluate
if [ "$blocked" -gt 0 ] || [ "$pending" -gt 0 ]; then
  table
  not_mergeable "the checks changed after the record was posted"
fi
gh pr merge "$pr" --repo "$repo" --squash --match-head-commit "$head" \
  || not_mergeable "gh pr merge failed"
echo "merged: #$pr at $head"
