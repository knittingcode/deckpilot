#!/usr/bin/env bash
# The pre-tag check: everything the release gate (validate-tag.sh) will
# check, run before the tag exists, so a tag never races main's CI
# (docs/releasing.md, "Release steps"). Read only unless --push is given.
#
#   tools/release-pipeline/pre-tag.sh <version> <sha> [--wait <minutes>] [--push [--sign]]
#
#   <version>   the release version, e.g. 0.21.0 or 0.21.0-rc.1 (tag v<version>)
#   <sha>       the commit to tag: the squash-merge commit of the release PR
#   --wait N    while required checks are still queued, running or not yet
#               reported, poll for up to N minutes instead of refusing at
#               once; a check that concluded with anything but success
#               refuses immediately
#   --push      when everything passed: create the annotated tag
#               (git tag -a, "DeckPilot <version>") and push it to origin,
#               which starts the release workflow
#   --sign      with --push: a signed tag (git tag -s) instead
#
# Refuses, with a message, unless:
#   1. v<version> is a release tag (the gate's expression);
#   2. <sha> is on origin/main (fetched first);
#   3. the tag exists neither locally nor on origin;
#   4. a stable version's CHANGELOG.md section at <sha> is dated
#      (## [X.Y.Z] - YYYY-MM-DD, as prepare-release writes it; a
#      pre-release uses its X.Y.Z section, dated or not);
#   5. the signing environment production-release is set up so the release
#      may read the signing secrets (check-environment.sh --maintainer:
#      no secret is read; the workflow repeats it with its own token).
#   6. the release gate itself passes for a tag v<version> on <sha>: the
#      gate script of <sha> (what release.yml will run), in a throwaway
#      clone that holds the tag, so nothing is created here. It checks the
#      version files at <sha> against the version (deckpilot-dev
#      check-versions: workspace, Cargo.lock, package.json,
#      tauri.conf.json, a non-empty CHANGELOG.md section), the MSI version,
#      and every required check (required-checks.txt of <sha> plus the
#      "Protect main" rules): the latest check run of each, on exactly
#      <sha>, completed with success; queued, running, missing, cancelled,
#      skipped or failed refuses;
#
# Environment:
#   REMOTE         the remote (default origin)
#   REPOSITORY     owner/name (default: from the remote's URL)
#   GH             the GitHub CLI (default gh); the tests inject a stub
#   DECKPILOT_DEV  how to run deckpilot-dev (default: built from <sha>, as
#                  the release workflow builds it from the tag)
#   GATE           the gate script (default: <sha>'s tools/release-pipeline/validate-tag.sh)
#   FETCH          false: do not fetch main first (the tests)
#   POLL_SECONDS   the interval of --wait (default 30)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=tools/release-pipeline/common.sh
source "$here/common.sh"

usage="usage: pre-tag.sh <version> <sha> [--wait <minutes>] [--push [--sign]]"
version="" target="" wait_minutes=0 push=false sign=false
while [ $# -gt 0 ]; do
  case "$1" in
    --wait)
      [[ "${2-}" =~ ^[0-9]+$ ]] || fail "--wait needs a number of minutes; $usage"
      wait_minutes="$2"
      shift 2
      ;;
    --push) push=true; shift ;;
    --sign) sign=true; shift ;;
    -*) fail "unknown option $1; $usage" ;;
    *)
      if [ -z "$version" ]; then
        version="$1"
      elif [ -z "$target" ]; then
        target="$1"
      else
        fail "unexpected argument $1; $usage"
      fi
      shift
      ;;
  esac
done
[ -n "$version" ] && [ -n "$target" ] || fail "$usage"
! $sign || $push || fail "--sign only applies with --push"
remote="${REMOTE:-origin}"
poll="${POLL_SECONDS:-30}"
if [ -z "$repository" ]; then
  repository=$(git config --get "remote.$remote.url" | sed -E 's#^(git@github\.com:|ssh://git@github\.com/|https://github\.com/)##; s#\.git$##')
fi
[[ "$repository" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] \
  || fail "cannot tell the GitHub repository from $remote's URL; set REPOSITORY=owner/name"
# check-environment.sh reads it from the environment.
export REPOSITORY="$repository"

# 1. The tag.
tag="v${version#v}"
version="${tag#v}"
[[ "$tag" =~ $TAG_PATTERN ]] \
  || fail "'$tag' is not a release tag: use X.Y.Z, X.Y.Z-alpha.N, X.Y.Z-beta.N or X.Y.Z-rc.N (no leading zeros, N >= 1)"

# 2. The commit, on main.
main_ref="refs/remotes/$remote/main"
if [ "${FETCH:-true}" != false ]; then
  git fetch -q --no-tags "$remote" "+refs/heads/main:$main_ref" || fail "cannot fetch main from $remote"
fi
sha=$(git rev-parse --verify --quiet "$target^{commit}") || fail "$target is not a commit here (fetch it first)"
git rev-parse --verify --quiet "$main_ref^{commit}" > /dev/null || fail "$main_ref is not available; fetch main first"
git merge-base --is-ancestor "$sha" "$main_ref" \
  || fail "$sha is not on $remote/main; tag the merge commit of the release pull request"
echo "commit $sha is on $remote/main"

# 3. The tag does not exist yet.
if git rev-parse --verify --quiet "refs/tags/$tag" > /dev/null; then
  fail "tag $tag already exists locally (at $(git rev-parse "refs/tags/$tag^{commit}")); a release tag is never moved or reused"
fi
status=0
git ls-remote --exit-code --tags "$remote" "refs/tags/$tag" > /dev/null || status=$?
case "$status" in
  0) fail "tag $tag already exists on $remote; a release tag is never moved or reused" ;;
  2) echo "tag $tag exists neither locally nor on $remote" ;;
  *) fail "cannot list the tags of $remote" ;;
esac

# 4. A stable release's notes are dated.
changelog=$(git show "$sha:CHANGELOG.md") || fail "CHANGELOG.md cannot be read at $sha"
if [[ "$tag" != *-* ]]; then
  grep -q -E "^## \[${version//./\\.}\] - [0-9]{4}-[0-9]{2}-[0-9]{2}\$" <<< "$changelog" \
    || fail "CHANGELOG.md at $sha has no dated section '## [$version] - YYYY-MM-DD'; prepare the release with deckpilot-dev prepare-release $version"
  echo "CHANGELOG.md has a dated section for $version"
fi

# 5. The protected signing environment (before any waiting).
"$here/check-environment.sh" --maintainer production-release \
  || fail "the release environment would block the release; fix it before tagging"

# 6. The release gate, on a throwaway clone that holds the tag.
work=$(mktemp -d "${TMPDIR:-/tmp}/deckpilot-pre-tag.XXXXXX")
trap 'rm -rf "$work"' EXIT
clone="$work/clone"
git clone -q --shared --no-checkout --no-tags "$(cd "$(git rev-parse --git-common-dir)" && pwd)" "$clone"
git -C "$clone" -c advice.detachedHead=false checkout -q --detach "$sha"
git -C "$clone" update-ref refs/remotes/origin/main "$(git rev-parse "$main_ref")"
git -C "$clone" tag "$tag" "$sha"
if [ -n "${DECKPILOT_DEV:-}" ] || [ -n "${GATE:-}" ]; then
  echo "::warning::DECKPILOT_DEV or GATE is set: not the gate of $sha (test hooks)"
fi
if [ -z "${DECKPILOT_DEV:-}" ]; then
  # deckpilot-dev of <sha>, as release.yml builds it in the tag's checkout;
  # into this checkout's target directory, so dependencies are reused.
  target_dir=$(cargo metadata --format-version 1 --no-deps \
    --manifest-path "$(git rev-parse --show-toplevel)/Cargo.toml" | jq -r .target_directory)
  CARGO_TARGET_DIR="$target_dir/pre-tag" cargo build --locked -q \
    --manifest-path "$clone/Cargo.toml" -p deckpilot-dev || fail "deckpilot-dev of $sha cannot be built"
  export DECKPILOT_DEV="$target_dir/pre-tag/debug/deckpilot-dev"
fi
gate="${GATE:-$clone/tools/release-pipeline/validate-tag.sh}"
[ -x "$gate" ] || fail "no release gate at $gate"

# run_gate: the gate as release.yml runs it, outputs in $work/outputs.
run_gate() {
  : > "$work/outputs"
  (cd "$clone" \
    && env -u RELEASE_REF -u RUN_SHA -u GITHUB_REPOSITORY -u REQUIRED_CHECKS_FILE GITHUB_OUTPUT="$work/outputs" \
      REPOSITORY="$repository" MAIN_REF=refs/remotes/origin/main GH="$gh" "$gate" "$tag") > "$work/gate.log" 2>&1
}
# pending: the gate refused only because required checks have not finished
# (queued, in progress, waiting, requested, pending, or no run yet).
pending() {
  local line items item
  line=$(grep -F '::error::required checks have not passed on ' "$work/gate.log") || return 1
  [ "$(grep -c '::error::' "$work/gate.log")" -eq 1 ] || return 1
  items="${line#*"passed on $sha:"}"
  [ "$items" != "$line" ] || return 1
  while IFS= read -r item; do
    item=$(sed 's/^[[:space:]]*//; s/[[:space:]]*$//' <<< "$item")
    [ -n "$item" ] || continue
    case "${item##*: }" in
      queued | in_progress | waiting | requested | pending) ;;
      "no check run for $sha") ;;
      *) return 1 ;;
    esac
  done < <(tr ';' '\n' <<< "$items")
}
deadline=$((SECONDS + wait_minutes * 60))
until run_gate; do
  if pending && [ "$SECONDS" -lt "$deadline" ]; then
    echo "waiting for required checks on $sha: $(grep -F '::error::' "$work/gate.log" | sed 's/.*passed on [0-9a-f]*://')"
    sleep "$poll"
    continue
  fi
  cat "$work/gate.log" >&2
  if pending; then
    fail "the release gate would refuse $tag on $sha: required checks have not finished; wait for main's CI on this commit (or pass --wait <minutes>), then run this again"
  fi
  fail "the release gate would refuse $tag on $sha (see above); do not tag"
done
grep -v '^::' "$work/gate.log" || true

echo "pre-tag check passed: $tag may be created on $sha ($(grep '^channel=' "$work/outputs" | cut -d= -f2))"
if ! $push; then
  echo "to release: git tag -a $tag $sha -m \"DeckPilot $version\" && git push $remote refs/tags/$tag"
  echo "(or run this again with --push)"
  exit 0
fi
mode=-a
! $sign || mode=-s
git tag "$mode" "$tag" "$sha" -m "DeckPilot $version" || fail "cannot create the tag $tag"
if ! git push "$remote" "refs/tags/$tag"; then
  git tag -d "$tag" > /dev/null
  fail "pushing $tag to $remote failed; the local tag was removed again"
fi
echo "pushed $tag ($sha) to $remote: the release workflow starts now"
