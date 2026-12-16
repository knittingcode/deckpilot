#!/usr/bin/env python3
"""Checks that the repository caught up with what is published on GitHub
Releases (workflow "Release consistency", daily; docs/releasing.md, "Public
documents"). Reads the GitHub API; changes nothing, deletes nothing.

    GH_TOKEN=... python3 -I tools/docs/release_consistency.py [owner/repo]

Fails when:
  - the latest stable release has no release-meta.json, or one of another tag;
  - the repository has no facts of it, website/src/data/release-facts/
    <version>.json (README's generated tables and the website show them;
    copy them from its release-meta.json's `facts`), or they differ from
    the `facts` its release-meta.json carries;
  - a published release has no section in CHANGELOG.md (a pre-release may
    use the section of its version without the suffix);
  - tools/release-pipeline/compat-baseline is not the latest stable tag;
  - plugins/first-party/released-pins.json has no pins of the latest stable
    release.
Reports, without failing: draft releases (they are never deleted here).
"""

import json
import os
import pathlib
import re
import sys
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
API = "https://api.github.com"
VERSION = re.compile(r"^v(\d+)\.(\d+)\.(\d+)(?:-(.+))?$")


def get(url):
    headers = {
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "deckpilot-release-consistency",
    }
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def releases(repo):
    found, page = [], 1
    while True:
        batch = get(f"{API}/repos/{repo}/releases?per_page=100&page={page}")
        found += batch
        if len(batch) < 100:
            return found
        page += 1


def main(argv):
    repo = argv[0] if argv else os.environ.get("GITHUB_REPOSITORY", "knittingcode/deckpilot")
    errors, notes = [], []
    every = [r for r in releases(repo) if VERSION.match(r["tag_name"])]
    published = [r for r in every if not r["draft"]]
    drafts = [r for r in every if r["draft"]]
    stable = [r for r in published if not r["prerelease"]]
    if not stable:
        errors.append("no published stable release")
        return report(errors, notes)

    def key(release):
        major, minor, patch, _ = VERSION.match(release["tag_name"]).groups()
        return (int(major), int(minor), int(patch))

    latest = max(stable, key=key)
    tag, version = latest["tag_name"], latest["tag_name"][1:]
    notes.append(f"latest stable release: {tag} ({latest['published_at']})")

    # release-meta.json and the facts the website shows
    assets = {asset["name"]: asset["browser_download_url"] for asset in latest["assets"]}
    meta = None
    if "release-meta.json" not in assets:
        errors.append(f"{tag} has no release-meta.json")
    else:
        meta = get(assets["release-meta.json"])
        if meta.get("tag") != tag or meta.get("version") != version:
            errors.append(f"{tag}: release-meta.json describes {meta.get('tag')} {meta.get('version')}")
    facts = (meta or {}).get("facts")
    snapshot = ROOT / f"website/src/data/release-facts/{version}.json"
    name = snapshot.relative_to(ROOT)
    if not snapshot.exists():
        errors.append(
            f"{tag}: {name} does not exist; the README and the website show the facts of the latest "
            "release from it (docs/releasing.md, \"Public documents\": after a publication)"
        )
    elif isinstance(facts, dict):
        if json.loads(snapshot.read_text()) != facts:
            errors.append(f"{tag}: {name} differs from the facts its release-meta.json carries")
        else:
            notes.append(f"{tag}: {name} matches its release-meta.json's facts")
    else:
        notes.append(f"{tag}: release-meta.json carries no facts (before they existed); {name} is the record")

    # CHANGELOG.md
    sections = set(re.findall(r"^## \[([^\]]+)\] - \d{4}-\d{2}-\d{2}", (ROOT / "CHANGELOG.md").read_text(), re.M))
    for release in published:
        name = release["tag_name"][1:]
        if name not in sections and name.split("-")[0] not in sections:
            errors.append(f"CHANGELOG.md has no dated section for the published release {release['tag_name']}")

    # compatibility baseline
    baseline = (ROOT / "tools/release-pipeline/compat-baseline").read_text().strip()
    if baseline != tag:
        errors.append(
            f"tools/release-pipeline/compat-baseline is {baseline}, the latest published release is {tag} "
            "(docs/releasing.md: move it after a publication)"
        )

    # pins of the bundled plugins
    pins = json.loads((ROOT / "plugins/first-party/released-pins.json").read_text())
    if not any(entry.get("release") == version for entry in pins.get("releases", [])):
        errors.append(f"plugins/first-party/released-pins.json has no pins of {tag}")

    for draft in drafts:
        notes.append(f"WARNING: draft release {draft['tag_name']} exists (created {draft['created_at']}); not deleted here")
    return report(errors, notes, warnings=[d["tag_name"] for d in drafts])


def report(errors, notes, warnings=()):
    actions = "GITHUB_ACTIONS" in os.environ
    lines = [f"- {note}" for note in notes] + [f"- **error**: {error}" for error in errors]
    for note in notes:
        print(note)
    for tag in warnings:
        print(f"::warning::draft release {tag} exists; delete or publish it deliberately" if actions else f"warning: draft {tag}")
    for error in errors:
        print(f"::error::{error}" if actions else f"error: {error}")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write("## Release consistency\n\n" + "\n".join(lines) + "\n")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
