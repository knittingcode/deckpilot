#!/usr/bin/env bash
# Tests of the release gate without GitHub and without real tags: a
# synthetic repository (tags on main and on a side branch, annotated and
# lightweight), the GitHub API answered from JSON fixtures by gh-stub.sh,
# and the structure of .github/workflows/release.yml.
#
#   tools/release-pipeline/test.sh [<work dir>]
#
# Needs git, jq, python3 with PyYAML and cargo (deckpilot-dev is built
# once). Nothing leaves <work dir> (default: a temporary directory).
# ok and bad never fail, so `check && ok || bad` is an if-then-else here.
# shellcheck disable=SC2015
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
here="$root/tools/release-pipeline"
work="${1:-$(mktemp -d "${TMPDIR:-/tmp}/release-pipeline-test.XXXXXX")}"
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

echo "== deckpilot-dev"
cargo build --manifest-path "$root/Cargo.toml" --locked -q -p deckpilot-dev
export DECKPILOT_DEV="$root/target/debug/deckpilot-dev"
export GH="$here/gh-stub.sh" STUB_DIR="$work/stub" REPOSITORY=example/DeckPilot
export MAIN_REF=refs/heads/main
mkdir -p "$STUB_DIR"
# Never the real repository's environment.
unset GITHUB_OUTPUT GITHUB_REPOSITORY GH_TOKEN GITHUB_TOKEN RELEASE_REF RUN_SHA

# A synthetic repository whose sources declare one version.
repo="$work/repo"
rm -rf "$repo"
git init -q -b main "$repo"
git -C "$repo" config user.name "Release test"
git -C "$repo" config user.email "release-test@example.invalid"
git -C "$repo" config commit.gpgsign false
git -C "$repo" config tag.gpgsign false

# sources <version>: commit sources that declare <version>.
sources() {
  local v="$1"
  mkdir -p "$repo/apps/desktop/src-tauri"
  printf '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "%s"\n' "$v" > "$repo/Cargo.toml"
  printf '[[package]]\nname = "deckpilot-agent"\nversion = "%s"\n\n[[package]]\nname = "serde"\nversion = "1.0.0"\n' "$v" > "$repo/Cargo.lock"
  printf '{\n  "name": "@deckpilot/desktop",\n  "version": "%s"\n}\n' "$v" > "$repo/apps/desktop/package.json"
  printf '{\n  "productName": "DeckPilot",\n  "version": "%s"\n}\n' "$v" > "$repo/apps/desktop/src-tauri/tauri.conf.json"
  printf '# Changelog\n\n## [%s] - Unreleased\n\n- Test notes.\n' "${v%%-*}" > "$repo/CHANGELOG.md"
  git -C "$repo" add -A
  git -C "$repo" commit -q -m "version $v"
}

# A fixture of check runs for <sha>: every pinned required check, with the
# conclusion given (or success), as GitHub lists them.
# checks <sha> [<name>=<status>/<conclusion>[@<id>]...]
checks() {
  local sha="$1"
  shift
  local runs="[]" id=100 name
  while IFS= read -r name; do
    id=$((id + 1))
    runs=$(jq --arg name "$name" --arg sha "$sha" --argjson id "$id" \
      '. + [{id: $id, name: $name, head_sha: $sha, status: "completed", conclusion: "success"}]' <<< "$runs")
  done < <(grep -v -e '^#' -e '^[[:space:]]*$' "$here/required-checks.txt")
  local spec status conclusion
  for spec in "$@"; do
    name="${spec%%=*}"
    status="${spec#*=}"
    id=$((id + 1))
    case "$status" in *@*) id="${status#*@}" status="${status%@*}" ;; esac
    conclusion="${status#*/}"
    status="${status%%/*}"
    [ "$conclusion" = none ] && conclusion=null || conclusion="\"$conclusion\""
    runs=$(jq --arg name "$name" --arg sha "${CHECK_SHA:-$sha}" --argjson id "$id" --arg status "$status" \
      --argjson conclusion "$conclusion" \
      '. + [{id: $id, name: $name, head_sha: $sha, status: $status, conclusion: $conclusion}]' <<< "$runs")
  done
  jq -n --argjson runs "$runs" '{total_count: ($runs | length), check_runs: $runs}' > "$STUB_DIR/check-runs-$sha.json"
}

# gate <tag>: run the gate in the synthetic repository at <tag>.
gate() {
  local tag="$1"
  if git -C "$repo" rev-parse --verify --quiet "refs/tags/$tag^{commit}" > /dev/null; then
    git -C "$repo" checkout -q --detach "refs/tags/$tag^{commit}"
  fi
  (cd "$repo" && GITHUB_OUTPUT="$work/output" "$here/validate-tag.sh" "$tag") > "$work/gate.log" 2>&1
}

# accepts <what> <tag> <expected outputs...>
accepts() {
  local what="$1" tag="$2"
  shift 2
  : > "$work/output"
  if ! gate "$tag"; then
    bad "$what: refused: $(grep '::error::' "$work/gate.log" || tail -n 3 "$work/gate.log")"
    return
  fi
  local expected
  for expected in "$@"; do
    grep -q -x -F "$expected" "$work/output" || {
      bad "$what: output lacks $expected: $(tr '\n' ' ' < "$work/output")"
      return
    }
  done
  ok "$what"
}

# refuses <what> <tag> <expected message>
refuses() {
  : > "$work/output"
  if gate "$2"; then
    bad "$1: accepted"
  elif grep -q -F -- "$3" "$work/gate.log"; then
    if [ -s "$work/output" ]; then bad "$1: refused but wrote outputs"; else ok "$1"; fi
  else
    bad "$1: unexpected failure: $(cat "$work/gate.log")"
  fi
}

echo "== tags on main"
sources 0.6.0-alpha.1
git -C "$repo" tag -a v0.6.0-alpha.1 -m "DeckPilot 0.6.0-alpha.1"
alpha=$(git -C "$repo" rev-parse HEAD)
sources 0.6.0-beta.2
git -C "$repo" tag v0.6.0-beta.2 # lightweight
beta=$(git -C "$repo" rev-parse HEAD)
sources 0.6.0-rc.10
git -C "$repo" tag -a v0.6.0-rc.10 -m "DeckPilot 0.6.0-rc.10"
rc=$(git -C "$repo" rev-parse HEAD)
sources 0.6.0
git -C "$repo" tag -a v0.6.0 -m "DeckPilot 0.6.0"
stable=$(git -C "$repo" rev-parse HEAD)
git -C "$repo" tag -a v0.6.1 -m "version mismatch: the sources say 0.6.0"
for sha in "$alpha" "$beta" "$rc" "$stable"; do checks "$sha"; done

accepts "stable tag" v0.6.0 version=0.6.0 channel=stable prerelease=false "sha=$stable" msi_version=0.6.0 manifest=latest.json
accepts "alpha tag (annotated)" v0.6.0-alpha.1 version=0.6.0-alpha.1 channel=prerelease prerelease=true "sha=$alpha"
accepts "beta tag (lightweight)" v0.6.0-beta.2 version=0.6.0-beta.2 channel=prerelease prerelease=true "sha=$beta"
accepts "rc tag" v0.6.0-rc.10 version=0.6.0-rc.10 channel=prerelease prerelease=true "sha=$rc" msi_version=0.6.0.40010 manifest=prerelease.json
tag_object=$(git -C "$repo" rev-parse v0.6.0)
[ "$tag_object" != "$stable" ] && ok "v0.6.0 is an annotated tag object" || bad "v0.6.0 is not annotated"
accepts "annotated tag dereferenced to its commit" v0.6.0 "sha=$stable"

echo "== malformed tags"
for tag in testv0.6.0 v0.6.0-bettta.1 v0.6 v01.0.0 v1.0.0-beta.0 v1.0.0-preview.1 v1.0.0-extra \
  0.6.0 V0.6.0 v0.6.0.1 v0.06.0 v0.6.0- v0.6.0-alpha v0.6.0-alpha.01 v0.6.0-ALPHA.1 v0.6.0-alpha1 \
  v0.6.0-alpha.1.2 v0.6.0+build.1 v0.6.0-rc.1+build "v0.6.0 " " v0.6.0" $'v0.6.0\nv0.6.1' v0.5.0-1 v0.5.0-2 ""; do
  refuses "malformed tag '$(printf '%q' "$tag")'" "$tag" "is not a release tag"
done
# The Rust classification agrees.
for tag in testv0.6.0 v0.6.0-bettta.1 v1.0.0-beta.0 v0.5.0-1; do
  if "$DECKPILOT_DEV" release-tag "$tag" > /dev/null 2>&1; then
    bad "deckpilot-dev release-tag accepts $tag"
  else
    ok "deckpilot-dev release-tag refuses $tag"
  fi
done
"$DECKPILOT_DEV" release-tag v0.6.0-rc.2 | grep -q -x "channel=prerelease" \
  && ok "deckpilot-dev release-tag classifies rc as prerelease" \
  || bad "deckpilot-dev release-tag classification"

echo "== commits"
refuses "version mismatch" v0.6.1 "do not match v0.6.1"
git -C "$repo" checkout -q main
sources 256.0.0
git -C "$repo" tag v256.0.0
checks "$(git -C "$repo" rev-parse HEAD)"
refuses "a version the Windows installer cannot carry" v256.0.0 "cannot be released"
git -C "$repo" checkout -q -b side "$stable"
sources 0.7.0
git -C "$repo" tag -a v0.7.0 -m "not on main"
side=$(git -C "$repo" rev-parse HEAD)
checks "$side"
refuses "tag outside main" v0.7.0 "is not on the protected main branch"
git -C "$repo" checkout -q main
refuses "tag that does not exist" v9.9.9 "does not exist"
# Started by hand on a branch instead of the tag (workflow_dispatch).
RELEASE_REF=refs/heads/main refuses "a manual run on a branch" v0.6.0 "run it on the tag"
RELEASE_REF=refs/tags/v0.6.0-alpha.1 refuses "a manual run on another tag" v0.6.0 "run it on the tag"
RELEASE_REF=refs/tags/v0.6.0 accepts "a manual run on the tag" v0.6.0 channel=stable
# The tag was moved between the push and the gate.
RUN_SHA="$alpha" refuses "a run for another commit than the tag's" v0.6.0 "the tag was moved"
RUN_SHA="$stable" accepts "a run for the tag's commit" v0.6.0 "sha=$stable"
# The checkout is somewhere else than the tag.
git -C "$repo" checkout -q --detach "$alpha"
: > "$work/output"
if (cd "$repo" && GITHUB_OUTPUT="$work/output" "$here/validate-tag.sh" v0.6.0) > "$work/gate.log" 2>&1; then
  bad "checkout of another commit: accepted"
elif grep -q -F "not at the tagged commit" "$work/gate.log"; then
  ok "checkout of another commit"
else
  bad "checkout of another commit: $(cat "$work/gate.log")"
fi
# A modified checkout.
git -C "$repo" checkout -q --detach v0.6.0
echo "# local change" >> "$repo/Cargo.toml"
if (cd "$repo" && GITHUB_OUTPUT="$work/output" "$here/validate-tag.sh" v0.6.0) > "$work/gate.log" 2>&1; then
  bad "modified checkout: accepted"
elif grep -q -F "is modified" "$work/gate.log"; then
  ok "modified checkout"
else
  bad "modified checkout: $(cat "$work/gate.log")"
fi
git -C "$repo" checkout -q -- Cargo.toml
MAIN_REF=refs/remotes/origin/main refuses "main branch not fetched" v0.6.0 "is not available"

echo "== required checks of exactly the tagged commit"
checks "$stable" "Rust (macos-latest)=completed/failure"
refuses "a required check failed (latest run)" v0.6.0 "Rust (macos-latest): failure"
checks "$stable" "Frontend=completed/failure@1"
accepts "an earlier failure re-run successfully" v0.6.0 channel=stable
checks "$stable" "Frontend=in_progress/none"
refuses "a required check still running" v0.6.0 "Frontend: in_progress"
checks "$stable" "Storage with SQLCipher=completed/cancelled"
refuses "a required check cancelled" v0.6.0 "Storage with SQLCipher: cancelled"
checks "$stable" "Rust (windows-latest)=completed/skipped"
refuses "a required check skipped" v0.6.0 "Rust (windows-latest): skipped"
checks "$stable"
jq '.check_runs |= map(select(.name != "Updater signing keys match"))' "$STUB_DIR/check-runs-$stable.json" > "$work/c.json"
mv "$work/c.json" "$STUB_DIR/check-runs-$stable.json"
refuses "a required check missing" v0.6.0 "Updater signing keys match: no check run"
# A successful run that belongs to another commit does not count.
checks "$stable"
jq --arg other "$alpha" '.check_runs |= map(if .name == "Frontend" then .head_sha = $other else . end)' \
  "$STUB_DIR/check-runs-$stable.json" > "$work/c.json"
mv "$work/c.json" "$STUB_DIR/check-runs-$stable.json"
refuses "a check run of another commit" v0.6.0 "Frontend: no check run"
rm -f "$STUB_DIR/check-runs-$stable.json"
refuses "no check runs at all" v0.6.0 "no check run for $stable"
checks "$stable"
# The branch rules add a required check that did not run.
jq -n '[{type: "deletion"}, {type: "required_status_checks", parameters: {required_status_checks: [{context: "Frontend"}, {context: "New required check"}]}}]' \
  > "$STUB_DIR/rules.json"
refuses "a check required by the branch rules" v0.6.0 "New required check: no check run"
checks "$stable" "New required check=completed/success"
accepts "the branch rules' checks passed" v0.6.0 channel=stable
grep -q "rules/branches/main" "$STUB_DIR/calls.log" && ok "the branch rules were read" || bad "the branch rules were not read"
rm -f "$STUB_DIR/rules.json"
checks "$stable"
accepts "unreadable branch rules: the pinned list applies" v0.6.0 channel=stable
grep -q "pinned required checks" "$work/gate.log" && ok "unreadable branch rules are reported" || bad "no warning for unreadable branch rules"

echo "== pre-tag check (before the tag exists)"
# A repository with an origin (a local bare repository), the stub's
# production-release environment, and pre-tag.sh with this checkout's gate.
gate_repo="$repo"
origin="$work/origin.git"
repo="$work/pretag"
rm -rf "$origin" "$repo"
git init -q --bare -b main "$origin"
git init -q -b main "$repo"
git -C "$repo" config user.name "Release test"
git -C "$repo" config user.email "release-test@example.invalid"
git -C "$repo" config commit.gpgsign false
git -C "$repo" config tag.gpgsign false
git -C "$repo" remote add origin "$origin"
sources 0.8.0 # "## [0.8.0] - Unreleased"
undated=$(git -C "$repo" rev-parse HEAD)
sed -i.bak 's/^## \[0\.8\.0\] - Unreleased$/## [0.8.0] - 2026-12-03/' "$repo/CHANGELOG.md" && rm "$repo/CHANGELOG.md.bak"
git -C "$repo" commit -q -am "date 0.8.0"
dated=$(git -C "$repo" rev-parse HEAD)
sources 0.8.1-rc.1
prerelease=$(git -C "$repo" rev-parse HEAD)
git -C "$repo" push -q origin main
sources 0.8.1-rc.2 # committed, not pushed: not on origin/main
unpushed=$(git -C "$repo" rev-parse HEAD)
for sha in "$undated" "$dated" "$prerelease" "$unpushed"; do checks "$sha"; done
rm -f "$STUB_DIR/rules.json"
mkdir -p "$STUB_DIR/environments"
jq -n '{name: "production-release", can_admins_bypass: false,
    protection_rules: [{type: "required_reviewers", reviewers: [{type: "User", reviewer: {login: "maintainer"}}]}],
    deployment_branch_policy: {custom_branch_policies: true, protected_branches: false}}' \
  > "$STUB_DIR/environments/production-release.json"
echo '{"total_count": 1, "branch_policies": [{"type": "tag", "name": "v*"}]}' \
  > "$STUB_DIR/environments/production-release-policies.json"

# pretag <args...>: pre-tag.sh in the repository, output in pretag.log.
pretag() {
  (cd "$repo" && GATE="$here/validate-tag.sh" POLL_SECONDS=1 "$here/pre-tag.sh" "$@") > "$work/pretag.log" 2>&1
}
# no_tags <what>: no tag was created, here or on origin.
no_tags() {
  if [ -z "$(git -C "$repo" tag -l)" ] && [ -z "$(git -C "$origin" tag -l)" ]; then
    ok "$1: no tag created"
  else
    bad "$1: a tag was created: $(git -C "$repo" tag -l) / $(git -C "$origin" tag -l)"
  fi
}
# pretag_accepts <what> <args...>
pretag_accepts() {
  local what="$1"
  shift
  if pretag "$@" && grep -q "pre-tag check passed" "$work/pretag.log"; then
    ok "$what"
  else
    bad "$what: refused: $(grep '::error::' "$work/pretag.log" || tail -n 3 "$work/pretag.log")"
  fi
}
# pretag_refuses <what> <expected message> <args...>
pretag_refuses() {
  local what="$1" message="$2"
  shift 2
  if pretag "$@"; then
    bad "$what: accepted"
  elif grep -q -F -- "$message" "$work/pretag.log"; then
    ok "$what"
  else
    bad "$what: unexpected failure: $(cat "$work/pretag.log")"
  fi
}

pretag_accepts "a stable version on main, checks passed" 0.8.0 "$dated"
grep -q -F "git tag -a v0.8.0 $dated" "$work/pretag.log" && ok "the tag command is printed" || bad "no tag command: $(cat "$work/pretag.log")"
no_tags "a check without --push"
pretag_accepts "a pre-release whose X.Y.Z section is not dated yet" 0.8.1-rc.1 "$prerelease"
pretag_accepts "a leading v is accepted" v0.8.1-rc.1 "$prerelease"
pretag_refuses "a malformed version" "is not a release tag" 0.8 "$dated"
pretag_refuses "a malformed pre-release" "is not a release tag" 0.8.1-rc.01 "$prerelease"
pretag_refuses "no commit given" "usage" 0.8.0
pretag_refuses "a commit that does not exist" "is not a commit" 0.8.0 0123456789abcdef0123456789abcdef01234567
pretag_refuses "a commit not on origin/main" "is not on origin/main" 0.8.1-rc.2 "$unpushed"
pretag_refuses "a stable version without a dated CHANGELOG.md section" "no dated section" 0.8.0 "$undated"
pretag_refuses "a version the sources do not declare" "do not match v0.8.1-rc.2" 0.8.1-rc.2 "$prerelease"
pretag_refuses "a stable version without notes" "no dated section '## [0.8.1]" 0.8.1 "$prerelease"
git -C "$repo" tag v0.8.0 "$dated"
pretag_refuses "a tag that exists locally" "already exists locally" 0.8.0 "$dated"
git -C "$repo" tag -d v0.8.0 > /dev/null
git -C "$origin" tag v0.8.0 "$undated"
pretag_refuses "a tag that exists on origin" "already exists on origin" 0.8.0 "$dated"
git -C "$origin" tag -d v0.8.0 > /dev/null
no_tags "refusals"

# The required checks, as the gate reads them.
checks "$dated" "Rust (macos-latest)=completed/failure"
pretag_refuses "a required check failed" "Rust (macos-latest): failure" 0.8.0 "$dated"
checks "$dated" "Frontend=in_progress/none"
pretag_refuses "a required check still running" "required checks have not finished" 0.8.0 "$dated"
checks "$dated" "Frontend=queued/none"
pretag_refuses "a required check queued" "Frontend: queued" 0.8.0 "$dated"
checks "$dated" "Storage with SQLCipher=completed/cancelled"
pretag_refuses "a required check cancelled" "Storage with SQLCipher: cancelled" 0.8.0 "$dated"
checks "$dated" "Rust (windows-latest)=completed/skipped"
pretag_refuses "a required check skipped" "Rust (windows-latest): skipped" 0.8.0 "$dated"
rm -f "$STUB_DIR/check-runs-$dated.json"
pretag_refuses "no check runs yet (CI not started)" "required checks have not finished" 0.8.0 "$dated"
checks "$dated"
jq --arg other "$undated" '.check_runs |= map(if .name == "Dependency licenses" then .head_sha = $other else . end)' \
  "$STUB_DIR/check-runs-$dated.json" > "$work/c.json"
mv "$work/c.json" "$STUB_DIR/check-runs-$dated.json"
pretag_refuses "a check run of another commit" "Dependency licenses: no check run" 0.8.0 "$dated"
no_tags "failed checks"

# --wait: pending checks are polled; a concluded failure is not.
checks "$dated" "Frontend=in_progress/none"
# Written aside and moved in, so the poll never reads half a file.
(sleep 3 && mkdir -p "$work/next" && STUB_DIR="$work/next" checks "$dated" "Frontend=in_progress/none@1" \
  && mv "$work/next/check-runs-$dated.json" "$STUB_DIR/") &
if pretag 0.8.0 "$dated" --wait 1 && grep -q "waiting for required checks" "$work/pretag.log"; then
  ok "--wait: polls until the running check has passed"
else
  bad "--wait: $(cat "$work/pretag.log")"
fi
wait
checks "$dated" "Updater signing keys match=completed/failure"
start=$SECONDS
pretag_refuses "--wait: a failed check refuses at once" "Updater signing keys match: failure" 0.8.0 "$dated" --wait 1
[ $((SECONDS - start)) -lt 30 ] && ! grep -q "waiting for" "$work/pretag.log" \
  && ok "--wait does not wait for a failed check" || bad "--wait waited for a failed check"
checks "$dated" "Frontend=queued/none"
pretag_refuses "--wait: still pending at the deadline" "required checks have not finished" 0.8.0 "$dated" --wait 0
pretag_refuses "--wait without minutes" "--wait needs a number" 0.8.0 "$dated" --wait
pretag_refuses "--sign without --push" "--sign only applies with --push" 0.8.0 "$dated" --sign
no_tags "--wait"

# The signing environment.
mv "$STUB_DIR/environments/production-release.json" "$work/env.json"
checks "$dated"
pretag_refuses "no production-release environment" "the release environment would block the release" 0.8.0 "$dated"
mv "$work/env.json" "$STUB_DIR/environments/production-release.json"

# --push: the annotated tag on exactly that commit, on origin.
checks "$dated" "Frontend=completed/failure"
pretag_refuses "--push with a failed check" "Frontend: failure" 0.8.0 "$dated" --push
no_tags "--push with a failed check"
checks "$dated"
if pretag 0.8.0 "$dated" --push \
  && [ "$(git -C "$origin" cat-file -t v0.8.0)" = tag ] \
  && [ "$(git -C "$origin" rev-parse 'v0.8.0^{commit}')" = "$dated" ] \
  && [ "$(git -C "$origin" for-each-ref --format='%(contents:subject)' refs/tags/v0.8.0)" = "DeckPilot 0.8.0" ]; then
  ok "--push: an annotated tag v0.8.0 on the commit, pushed to origin"
else
  bad "--push: $(cat "$work/pretag.log")"
fi
pretag_refuses "--push again" "already exists" 0.8.0 "$dated" --push
# Without REPOSITORY: owner/name from origin's URL (a GitHub URL that git
# rewrites to the local origin), and it reaches the environment check.
git -C "$repo" remote set-url origin https://github.com/example/DeckPilot.git
git -C "$repo" config url."$origin".insteadOf https://github.com/example/DeckPilot.git
if (unset REPOSITORY && pretag 0.8.1-rc.1 "$prerelease") && grep -q "pre-tag check passed" "$work/pretag.log" \
  && grep -q "repos/example/DeckPilot/environments/production-release" "$STUB_DIR/calls.log"; then
  ok "without REPOSITORY, the repository comes from origin's URL"
else
  bad "REPOSITORY from origin's URL: $(cat "$work/pretag.log")"
fi
git -C "$repo" remote set-url origin "$origin"
if (unset REPOSITORY && pretag 0.8.1-rc.1 "$prerelease"); then
  bad "an origin that is not on GitHub, without REPOSITORY: accepted"
elif grep -q -F "set REPOSITORY=owner/name" "$work/pretag.log"; then
  ok "an origin that is not on GitHub, without REPOSITORY"
else
  bad "an origin that is not on GitHub: $(cat "$work/pretag.log")"
fi
# A required check list from the caller's environment is not used.
checks "$prerelease" "Frontend=completed/failure"
REQUIRED_CHECKS_FILE=/dev/null pretag_refuses "REQUIRED_CHECKS_FILE from the environment is ignored" "Frontend: failure" 0.8.1-rc.1 "$prerelease"
repo="$gate_repo"

echo "== release workflow structure"
if python3 "$here/check-workflow-gate.py" "$root/.github/workflows/release.yml" > "$work/structure.log" 2>&1; then
  ok "every job of release.yml depends on validate-tag"
else
  bad "release.yml: $(cat "$work/structure.log")"
fi
# The structural check notices a job without the gate.
cp "$root/.github/workflows/release.yml" "$work/ungated.yml"
printf '  sneaky:\n    runs-on: ubuntu-latest\n    if: needs.validate-tag.result == '"'success'"'\n    steps:\n      - run: echo\n' >> "$work/ungated.yml"
python3 "$here/check-workflow-gate.py" "$work/ungated.yml" > "$work/structure.log" 2>&1 \
  && bad "a job without needs: validate-tag passes the structural check" \
  || { grep -q "job sneaky does not depend on validate-tag" "$work/structure.log" && ok "a job without the gate is caught" || bad "structure: $(cat "$work/structure.log")"; }
python3 - "$root/.github/workflows/release.yml" "$work/writing-gate.yml" << 'EOF'
import sys, yaml
workflow = yaml.safe_load(open(sys.argv[1]))
workflow["jobs"]["validate-tag"]["permissions"]["contents"] = "write"
workflow["permissions"] = {"contents": "write"}
yaml.safe_dump(workflow, open(sys.argv[2], "w"))
EOF
python3 "$here/check-workflow-gate.py" "$work/writing-gate.yml" > "$work/structure.log" 2>&1 \
  && bad "write permissions pass the structural check" \
  || { grep -q "validate-tag may not have contents: write" "$work/structure.log" \
    && grep -q "workflow-level permission contents: write" "$work/structure.log" \
    && ok "write permissions of the gate or the workflow are caught" || bad "structure: $(cat "$work/structure.log")"; }
# Publication: the publish job, in the production-release environment,
# behind the publication gate; signing secrets only in that environment; no
# other job may write.
# mutate <name> <python statement on `jobs`> <expected message>
mutate() {
  python3 - "$root/.github/workflows/release.yml" "$work/$1.yml" "$2" << 'EOF'
import sys, yaml
workflow = yaml.safe_load(open(sys.argv[1]))
jobs = workflow["jobs"]
exec(sys.argv[3])
yaml.safe_dump(workflow, open(sys.argv[2], "w"))
EOF
  if python3 "$here/check-workflow-gate.py" "$work/$1.yml" > "$work/structure.log" 2>&1; then
    bad "$1: passes the structural check"
  elif grep -q -F -- "$3" "$work/structure.log"; then
    ok "$1 is caught"
  else
    bad "$1: $(cat "$work/structure.log")"
  fi
}
mutate "publishing without the approval environment" 'del jobs["publish"]["environment"]' "publish must run in the environment 'production-release'"
mutate "publishing in another environment" 'jobs["publish"]["environment"] = "release"' "publish must run in the environment 'production-release'"
mutate "signing without the environment" 'del jobs["build"]["environment"]' "job build uses signing secrets outside the environment"
# shellcheck disable=SC2016 # a literal GitHub expression
mutate "signing secrets in another job" 'jobs["verify"]["env"] = {"K": "${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}"}' "job verify uses signing secrets outside the environment"

echo "== downstream distribution jobs never write the release"
# check-workflow-gate.py --downstream (docs/distribution/README.md, 6.1):
# this repository passes; every fixture under fixtures/downstream/reject
# fails with the message its first line names, alone and among this
# repository's workflows; every fixture under accept passes. Fixtures keep
# their file names: a workflow named distribute* is downstream as a whole.
downstream() { python3 -I "$here/check-workflow-gate.py" --downstream "$1" > "$work/downstream.log" 2>&1; }
downstream "$root/.github/workflows" && ok "this repository: $(cat "$work/downstream.log")" || bad "downstream: $(cat "$work/downstream.log")"
# downstream_dir <fixture> [with-repository]
downstream_dir() {
  rm -rf "$work/downstream" && mkdir -p "$work/downstream"
  [ "${2-}" != with-repository ] || cp "$root"/.github/workflows/*.yml "$work/downstream/"
  cp "$1" "$work/downstream/"
}
count=0
for fixture in "$here"/fixtures/downstream/reject/*.yml; do
  name=$(basename "$fixture" .yml)
  expected=$(sed -n '1s/^# expect: //p' "$fixture")
  [ -n "$expected" ] || {
    bad "$name: no '# expect:' line"
    continue
  }
  for mode in alone with-repository; do
    downstream_dir "$fixture" "$mode"
    if downstream "$work/downstream"; then
      bad "downstream $name ($mode): passes"
    elif grep -q -F -- "$expected" "$work/downstream.log"; then
      ok "downstream $name ($mode) is caught"
    else
      bad "downstream $name ($mode): $(cat "$work/downstream.log")"
    fi
  done
  count=$((count + 1))
done
[ "$count" -ge 15 ] && ok "$count downstream rejection fixtures" || bad "only $count downstream rejection fixtures"
for fixture in "$here"/fixtures/downstream/accept/*.yml; do
  name=$(basename "$fixture" .yml)
  downstream_dir "$fixture" with-repository
  if downstream "$work/downstream" && grep -q "none can write the release" "$work/downstream.log"; then
    ok "downstream $name passes"
  else
    bad "downstream $name: $(cat "$work/downstream.log")"
  fi
done

echo "== release updates keep the tag"
# GitHub detaches a draft from its tag when an update omits tag_name
# (v0.6.0-alpha.1): every release PATCH in release.yml sends it.
if python3 - "$root/.github/workflows/release.yml" << 'EOF'
import re, sys, yaml
jobs = yaml.safe_load(open(sys.argv[1]))["jobs"]
runs = [step.get("run", "") for job in jobs.values() for step in job.get("steps", [])]
patches = [run for run in runs if re.search(r"-X PATCH \S*releases/", run)]
assert patches, "no release update found"
for run in patches:
    command = run[run.index("-X PATCH"):].split("\n\n")[0]
    assert "tag_name=" in command, command
EOF
then
  ok "every release update in release.yml sends tag_name"
else
  bad "a release update in release.yml omits tag_name"
fi

echo "== signing secrets only in the protected environment"
if python3 - "$root/.github/workflows/release.yml" << 'EOF'
import sys, yaml
steps = yaml.safe_load(open(sys.argv[1]))["jobs"]["prepare"]["steps"]
runs = [step.get("run", "") for step in steps]
check = "python3 -I .github/scripts/updater-key-pair.py --pinned .github/updater.pub --require-variable"
# The key-pair check comes before any toolchain, dependency or build step.
assert runs.index(check) < runs.index("rustup toolchain install"), runs
EOF
then
  ok "release prepare checks the signing key against the pinned public key first"
else
  bad "release prepare does not check the signing key against .github/updater.pub first"
fi
isolation() { python3 "$here/check-secret-isolation.py" "$1" > "$work/isolation.log" 2>&1; }
isolation "$root/.github/workflows" && ok "$(cat "$work/isolation.log")" || bad "isolation: $(cat "$work/isolation.log")"
# isolated <what> <expected message> <python statement on `workflow`> <workflow file>
isolated() {
  rm -rf "$work/workflows" && cp -R "$root/.github/workflows" "$work/workflows"
  python3 - "$work/workflows/$4" "$3" << 'EOF'
import sys, yaml
workflow = yaml.safe_load(open(sys.argv[1]))
exec(sys.argv[2])
yaml.safe_dump(workflow, open(sys.argv[1], "w"))
EOF
  if isolation "$work/workflows"; then
    bad "$1: passes the isolation check"
  elif grep -q -F -- "$2" "$work/isolation.log"; then
    ok "$1 is caught"
  else
    bad "$1: $(cat "$work/isolation.log")"
  fi
}
# shellcheck disable=SC2016 # literal GitHub expressions
isolated "a signing secret in the required check" "uses signing secrets in a workflow that pull requests trigger" \
  'workflow["jobs"]["signing"]["env"] = {"K": "${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}"}' signing-check.yml
isolated "the Apple check without the environment" "job apple uses signing secrets outside the environment" \
  'del workflow["jobs"]["apple"]["environment"]' apple-signing-check.yml
isolated "update continuity without the environment" "job continuity uses signing secrets outside the environment" \
  'del workflow["jobs"]["continuity"]["environment"]' update-continuity.yml
isolated "a pull_request_target trigger" "trigger pull_request_target is not allowed" \
  'workflow[True] = {"pull_request_target": None}' apple-signing-check.yml
mutate "publishing without the publication gate" 'jobs["publish"]["needs"] = ["validate-tag"]' "publish must need publish-gate"
mutate "another job in the environment" 'jobs["verify"]["environment"] = "production-release"' "job verify may not use the environment"
mutate "a draft that does not wait for the installer checks" 'jobs["draft"]["needs"].remove("packaging")' "draft must need packaging"
mutate "installer checks without the pre-release flag" 'del jobs["packaging"]["with"]["prerelease"]' "packaging must pass prerelease"
mutate "installer checks with another MSI version" 'jobs["packaging"]["with"]["msi-version"] = "0.6.0"' "packaging must pass msi-version"
mutate "installer checks with secrets" 'jobs["packaging"]["secrets"] = "inherit"' "packaging must not pass secrets"
mutate "no installer checks" 'del jobs["packaging"]; jobs["draft"]["needs"].remove("packaging")' "no job packaging calling"
mutate "secrets read before the environment check" 'jobs["prepare"]["needs"] = ["validate-tag"]' "job prepare uses the environment or secrets without needing environment-gate"
mutate "publishing without the environment check" 'jobs["publish"]["needs"] = ["validate-tag", "publish-gate"]; jobs["publish-gate"]["needs"] = ["validate-tag", "verify"]; jobs["verify"]["needs"] = ["validate-tag", "compatibility"]' "job publish uses the environment or secrets without needing environment-gate"
# shellcheck disable=SC2016 # a literal GitHub expression
mutate "a new secret-using job without the check" 'jobs["extra"] = {"needs": "validate-tag", "runs-on": "ubuntu-latest", "timeout-minutes": 5, "permissions": {"contents": "read"}, "steps": [{"run": "true", "env": {"K": "${{ secrets.SOME_TOKEN }}"}}]}' "job extra uses the environment or secrets without needing environment-gate"
# Fail closed: a secret-holding job must not run after the environment
# gate failed or was skipped.
# shellcheck disable=SC2016 # literal GitHub expressions
{
  mutate "signing after a failed environment check (always)" 'jobs["build"]["if"] = "${{ always() }}"' "job build uses the environment or secrets and may not run after a failed dependency"
  mutate "secrets read after a failed environment check (!cancelled)" 'jobs["prepare"]["if"] = "${{ !cancelled() }}"' "job prepare uses the environment or secrets and may not run after a failed dependency"
  mutate "publishing after a failed dependency (failure)" 'jobs["publish"]["if"] = "failure() || success()"' "job publish uses the environment or secrets and may not run after a failed dependency"
  mutate "secrets behind the environment check only through another job" 'jobs["build"]["needs"].remove("environment-gate")' "job build uses the environment or secrets and must need environment-gate directly"
}
mutate "no environment check" 'del jobs["environment-gate"]; [j.__setitem__("needs", [n for n in (j["needs"] if isinstance(j.get("needs"), list) else [j.get("needs")]) if n and n != "environment-gate"]) for j in jobs.values() if j.get("needs")]' "no job environment-gate"
mutate "an environment check in the environment" 'jobs["environment-gate"]["environment"] = "production-release"' "environment-gate must not use an environment"
mutate "a job without a timeout" 'del jobs["manifest"]["timeout-minutes"]' "job manifest has no timeout-minutes"
mutate "an action pinned to a tag" 'jobs["draft"]["steps"][0]["uses"] = "actions/checkout@v4"' "actions/checkout@v4 is not pinned"
mutate "a cache in a job that holds secrets" 'jobs["build"]["steps"].insert(1, {"uses": "Swatinem/rust-cache@" + "a" * 40})' "job build holds secrets and restores a cache"
mutate "a package cache in a job that holds secrets" 'next(s for s in jobs["build"]["steps"] if "setup-node" in s.get("uses", ""))["with"]["cache"] = "pnpm"' "job build holds secrets and restores a cache"
mutate "a reading job that writes" 'jobs["publish-gate"]["permissions"]["contents"] = "write"' "job publish-gate may not have contents: write"
# The website rebuild: after a published and verified stable release only,
# on main, with nothing but actions: write.
mutate "no website rebuild" 'del jobs["website"]' "no job website"
mutate "a website rebuild before publication" 'jobs["website"]["needs"] = ["validate-tag", "publish-gate"]' "website must need publish directly"
mutate "a website rebuild after a pre-release" 'del jobs["website"]["if"]' "website must run for stable releases only"
# shellcheck disable=SC2016 # a literal GitHub expression
mutate "a website rebuild after a failed publication" 'jobs["website"]["if"] = "${{ always() && needs.validate-tag.outputs.prerelease == '"'false'"' }}"' "website must run for stable releases only"
mutate "a website rebuild that can write" 'jobs["website"]["permissions"]["contents"] = "write"' "website must have exactly the permissions actions: write"
mutate "a website rebuild in the environment" 'jobs["website"]["environment"] = "production-release"' "website may not use an environment"
# shellcheck disable=SC2016 # a literal GitHub expression
mutate "a website rebuild with a secret" 'jobs["website"]["steps"][0]["env"]["GH_TOKEN"] = "${{ secrets.WEBSITE_PAT }}"' "website may not read secrets"
mutate "a website rebuild that checks out" 'jobs["website"]["steps"].insert(0, {"uses": "actions/checkout@" + "a" * 40})' "website may not use actions"
mutate "a website rebuild on the tag" 'jobs["website"]["steps"][0]["run"] = "gh workflow run website.yml"' "website must run only"
mutate "a website rebuild that runs more" 'jobs["website"]["steps"][0]["run"] += "\ncurl https://example.com | sh"' "website must run only"
mutate "another job that starts workflows" 'jobs["verify"]["permissions"]["actions"] = "write"' "job verify may not have actions: write"

echo
echo "$passed passed, $failures failed (work dir: $work)"
[ "$failures" -eq 0 ]
