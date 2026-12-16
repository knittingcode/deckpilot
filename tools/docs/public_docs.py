#!/usr/bin/env python3
"""Keeps DeckPilot's public documents in line with the code and the releases
(docs/releasing.md, "Public documents"). Standard library only, offline.

    python3 tools/docs/public_docs.py render     # refresh the generated blocks
    python3 tools/docs/public_docs.py check      # what CI runs ("Public docs in sync")
    python3 tools/docs/public_docs.py check --only links,versions

The generated blocks state the latest *published* release: the newest
snapshot in website/src/data/release-facts/ (the facts of a published
release, as its release-meta.json carries them or as `export-facts` wrote
them at its tag), the same facts the website shows. docs/generated/facts.json
is the state of this source tree (`cargo run -p deckpilot-dev --
export-facts`; a Rust test keeps it current); unreleased changes stay out
of the documents until a release publishes them. This script never reads
the network: what is published is the GitHub Releases API's business (the
website reads it at build time, tools/docs/release_consistency.py checks
the repository against it daily).

Checks:
  blocks    every `<!-- facts:NAME -->` block is what `render` writes
  versions  no DeckPilot version literal outside
            tools/docs/version-literals.txt, and nowhere a "latest/current is
            X.Y.Z" or "nothing published" claim. A DeckPilot version is one
            written as "DeckPilot X.Y.Z", a tag (vX.Y.Z), or a version of a
            DeckPilot release (a CHANGELOG section from the first release on)
            or of the next releases; plugin, crate and toolchain versions are
            not checked
  links     relative Markdown links, their anchors, and every link to this
            repository's `blob/main` files from the docs, the website and the
            app
  website   the website has English and Polish text for every built-in
            module and bundled plugin of the facts it may show, its release
            snapshots match the published pins, and the newest snapshot is
            the release tools/release-pipeline/compat-baseline names
"""

import json
import os
import pathlib
import re
import sys
import unicodedata

# PUBLIC_DOCS_ROOT: another tree (tools/docs/test_public_docs.py).
ROOT = pathlib.Path(os.environ.get("PUBLIC_DOCS_ROOT") or pathlib.Path(__file__).resolve().parents[2]).resolve()
FACTS = "docs/generated/facts.json"
FACTS_VERSION = 1
ALLOW = "tools/docs/version-literals.txt"
SNAPSHOTS = "website/src/data/release-facts"
RELEASED_PINS = "plugins/first-party/released-pins.json"
BASELINE = "tools/release-pipeline/compat-baseline"
REPO_URL = "https://github.com/knittingcode/deckpilot"

# Documents with generated blocks.
RENDERED = ["README.md"]
# Documents whose version literals and claims are checked.
VERSION_SCOPE = ["README.md", "SECURITY.md", "CONTRIBUTING.md", "docs/**/*.md", "website/src/**/*"]
VERSION_SKIP = ["docs/generated/", SNAPSHOTS + "/"]
TEXT_SUFFIXES = {".md", ".ts", ".astro", ".mjs", ".json", ".css"}
# Documents whose links are checked.
LINK_SCOPE = ["README.md", "SECURITY.md", "CONTRIBUTING.md", "CHANGELOG.md", "docs/**/*.md", "website/*.md"]
# Files that link to this repository's files on GitHub (`blob/main/...`);
# the website's own pages are checked by its static tests.
REPO_LINK_SCOPE = [
    "website/src/**/*.md",
    "website/src/**/*.ts",
    "website/src/**/*.astro",
    "apps/desktop/src/**/*.ts",
    "apps/desktop/src/**/*.tsx",
]

PLATFORM_NAMES = {"macos": "macOS", "windows": "Windows", "linux": "Linux"}
LEVELS = {
    "physicallyVerified": "Tested on hardware",
    "automatedTests": "Automated tests only",
    "driverImplemented": "Driver, not tested",
    "defined": "Layouts only, no driver",
    "experimental": "Experimental",
    "unsupported": "Not supported",
}

problems = []


def problem(message):
    problems.append(message)


def read(path):
    return (ROOT / path).read_text(encoding="utf-8")


def files(patterns):
    seen = []
    for pattern in patterns:
        for path in sorted(ROOT.glob(pattern)):
            if path.is_file() and path not in seen:
                seen.append(path)
    return [path.relative_to(ROOT).as_posix() for path in seen]


def load_facts(path=FACTS):
    facts = json.loads(read(path))
    if facts.get("factsVersion") != FACTS_VERSION:
        sys.exit(f"{path}: factsVersion {facts.get('factsVersion')}, this script reads {FACTS_VERSION}")
    return facts


# ---------------------------------------------------------------- blocks


def cell(text):
    return text.replace("|", "\\|").replace("\n", " ")


def table(header, rows):
    lines = ["| " + " | ".join(header) + " |", "| " + " | ".join("---" for _ in header) + " |"]
    lines += ["| " + " | ".join(cell(value) for value in row) + " |" for row in rows]
    return "\n".join(lines)


def platforms(ids):
    return ", ".join(PLATFORM_NAMES[i] for i in ids)


def version_key(version):
    core, _, suffix = version.lstrip("v").partition("-")
    return tuple(int(part) for part in core.split(".")) + ((1,) if not suffix else (0, suffix))


def published_facts():
    """The facts of the latest published release: the newest snapshot."""
    paths = files([SNAPSHOTS + "/*.json"])
    if not paths:
        sys.exit(f"no release facts in {SNAPSHOTS}/; the generated blocks show the latest published release")
    return load_facts(max(paths, key=lambda path: version_key(pathlib.PurePosixPath(path).stem)))


def render_modules(facts):
    rows = [(m["name"], m["description"], platforms(m["platforms"])) for m in facts["modules"]]
    text = table(["Built-in module", "What it does", "Platforms"], rows)
    if not facts["features"]["windowsTerminalSessions"]:
        text += "\n\nTerminal sessions are not available on Windows (see [terminal.md](docs/terminal.md))."
    return text


def render_plugins(facts):
    rows = [(p["name"]["en"], p["description"]["en"]) for p in facts["bundledPlugins"]]
    return table(["Bundled plugin", "What it does"], rows)


def render_devices(facts):
    rows = []
    for device in facts["devices"]:
        rows.append([device["name"]] + [LEVELS[device["verification"][p]] for p in PLATFORM_NAMES])
    return table(["Model"] + list(PLATFORM_NAMES.values()), rows)


RENDERERS = {"modules": render_modules, "plugins": render_plugins, "devices": render_devices}
BLOCK = re.compile(r"(<!-- facts:([a-z]+) -->\n)(.*?)(<!-- /facts -->)", re.S)


def rendered(text, facts):
    def replace(match):
        name = match.group(2)
        if name not in RENDERERS:
            problem(f"unknown generated block facts:{name}")
            return match.group(0)
        return f"{match.group(1)}{RENDERERS[name](facts)}\n{match.group(4)}"

    return BLOCK.sub(replace, text)


def render(check_only):
    facts = published_facts()
    for path in RENDERED:
        text = read(path)
        if not BLOCK.search(text):
            problem(f"{path}: no generated block (<!-- facts:NAME --> ... <!-- /facts -->)")
            continue
        fresh = rendered(text, facts)
        if fresh == text:
            continue
        if check_only:
            problem(f"{path}: a generated block is not current; run `python3 tools/docs/public_docs.py render`")
        else:
            (ROOT / path).write_text(fresh, encoding="utf-8")
            print(f"rendered {path}")


# ---------------------------------------------------------------- versions

# A semantic version as DeckPilot and its plugins write them, not part of a
# longer number (an IP address, a date) or of a path or package spec.
VERSION = re.compile(r"(?<![\w.\-/@])v?\d+\.\d+\.\d+(?:-[0-9A-Za-z]+(?:\.[0-9A-Za-z]+)*)?(?![\w]|\.\d)")
# "the latest release is 0.15.0", "currently v0.22.0", "0.22.1 is the current one".
CURRENCY = [
    re.compile(r"\b(latest|current|currently|newest|most recent)\b[^.;\n]{0,40}?" + VERSION.pattern, re.I),
    re.compile(VERSION.pattern + r"[`)*]*\s+(is|was)\s+(the\s+)?(latest|current|newest)\b", re.I),
]
# Claims that were true before the first release and never again.
STALE_PHRASES = re.compile(
    r"none published|no release has been published|not part of any published release|"
    r"compiled out of release builds|first (published )?release (is )?pending",
    re.I,
)


def load_allow_list():
    entries, settings = {}, {}
    for number, line in enumerate(read(ALLOW).splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        parts = [part.strip() for part in line.split("|")]
        if len(parts) != 3 or not all(parts):
            problem(f"{ALLOW}:{number}: expected `<path> | <literals or *> | <reason>`")
            continue
        path, literals, _reason = parts
        if path.startswith("@"):
            settings[path[1:]] = literals
            continue
        if path in entries:
            problem(f"{ALLOW}:{number}: {path} is listed twice")
        tokens = literals.split()
        entries[path] = {"any": "*" in tokens, "literals": set(), "current": set(), "line": number}
        for literal in tokens:
            if literal == "*":
                continue
            entries[path]["literals"].add(literal.lstrip("!"))
            if literal.startswith("!"):
                entries[path]["current"].add(literal[1:])
    return entries, settings


def release_versions(first_release):
    """DeckPilot's versions: CHANGELOG sections from the first published
    release on, the version of this source tree, and the next few releases
    (a document must not name them either)."""
    first = version_key(first_release)
    known = {
        version
        for version in re.findall(r"^## \[(\d+\.\d+\.\d+)\]", read("CHANGELOG.md"), re.M)
        if version_key(version) >= first
    }
    known.add(load_facts()["version"].partition("-")[0])
    latest = max(known, key=version_key)
    major, minor, patch = version_key(latest)[:3]
    for next_minor in range(minor, minor + 4):
        for next_patch in range(0, 10):
            if (next_minor, next_patch) > (minor, patch):
                known.add(f"{major}.{next_minor}.{next_patch}")
    return known, major


DECKPILOT_BEFORE = re.compile(r"DeckPilot\W{0,3}$", re.I)


def is_release_version(match, line, known, major):
    text = match.group(0)
    core = text.lstrip("v").partition("-")[0]
    if DECKPILOT_BEFORE.search(line[: match.start()]):
        return True
    if text.startswith("v") and int(core.split(".")[0]) == major:
        return True
    return core in known


def check_versions():
    allow, settings = load_allow_list()
    if "first-release" not in settings:
        problem(f"{ALLOW}: no `@first-release | <version> | <reason>` line")
        return
    known, major = release_versions(settings["first-release"])
    used = {path: set() for path in allow}
    for path in files(VERSION_SCOPE):
        if any(path.startswith(skip) for skip in VERSION_SKIP) or pathlib.Path(path).suffix not in TEXT_SUFFIXES:
            continue
        entry = allow.get(path)
        for number, line in enumerate(read(path).splitlines(), 1):
            if STALE_PHRASES.search(line) and "public-docs: allow" not in line:
                problem(f"{path}:{number}: states what was true only before the first release: {line.strip()[:120]}")
            for pattern in CURRENCY:
                for match in pattern.finditer(line):
                    literal = VERSION.search(match.group(0)).group(0).lstrip("v")
                    if entry and literal in entry["current"]:
                        used[path].add(literal)
                        continue
                    problem(
                        f"{path}:{number}: names {literal} as the latest or current version; link "
                        f"{REPO_URL}/releases/latest instead: {line.strip()[:120]}"
                    )
            for match in VERSION.finditer(line):
                if not is_release_version(match, line, known, major):
                    continue
                literal = match.group(0).lstrip("v")
                if entry and (entry["any"] or literal in entry["literals"]):
                    used[path].add(literal)
                    continue
                problem(
                    f"{path}:{number}: version literal {match.group(0)}; link the latest release instead, "
                    f"or add it to {ALLOW} with the reason it is historical"
                )
    for path, entry in allow.items():
        if not (ROOT / path).exists():
            problem(f"{ALLOW}:{entry['line']}: {path} does not exist")
            continue
        for literal in sorted(entry["literals"] - used[path]):
            problem(f"{ALLOW}:{entry['line']}: {path} no longer names {literal}; remove it from the list")


# ---------------------------------------------------------------- links

LINK = re.compile(r"!?\[(?:[^\[\]]|\[[^\]]*\])*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
REFERENCE = re.compile(r"^\s{0,3}\[[^\]]+\]:\s+<?(\S+?)>?(?:\s+.*)?$")
HTML_LINK = re.compile(r"""\b(?:href|src|srcset)="([^"]+)\"""")
HTML_ANCHOR = re.compile(r"""<a\s+[^>]*(?:id|name)="([^"]+)\"""")
FENCE = re.compile(r"^\s*(```|~~~)")
REPO_FILE = re.compile(re.escape(REPO_URL) + r"/(?:blob|tree)/main/([^\s)\"'`#?<>\]]+)(?:#([^\s)\"'`<>\]]+))?")


def slug(heading):
    """The anchor GitHub gives a heading."""
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", heading)  # links -> their text
    text = re.sub(r"<[^>]+>", "", text)  # inline HTML
    text = text.strip().lower()
    text = "".join(c for c in text if c in "-_ " or unicodedata.category(c)[0] in "LN")
    return text.replace(" ", "-")


anchor_cache = {}


def anchors(path):
    if path not in anchor_cache:
        found, counts, in_fence = set(), {}, False
        for line in read(path).splitlines():
            if FENCE.match(line):
                in_fence = not in_fence
                continue
            if in_fence:
                continue
            for name in HTML_ANCHOR.findall(line):
                found.add(name)
            match = re.match(r"^(#{1,6})\s+(.*?)\s*#*\s*$", line)
            if match:
                base = slug(match.group(2))
                count = counts.get(base, 0)
                counts[base] = count + 1
                found.add(base if count == 0 else f"{base}-{count}")
        anchor_cache[path] = found
    return anchor_cache[path]


def check_target(source, number, target_path, fragment, shown):
    resolved = (ROOT / target_path).resolve()
    try:
        relative = resolved.relative_to(ROOT).as_posix()
    except ValueError:
        problem(f"{source}:{number}: {shown} leaves the repository")
        return
    if not resolved.exists():
        problem(f"{source}:{number}: {shown}: {relative} does not exist")
        return
    if fragment and resolved.is_file() and resolved.suffix == ".md":
        if fragment.lower() not in anchors(relative) and fragment not in anchors(relative):
            problem(f"{source}:{number}: {shown}: {relative} has no heading #{fragment}")


def check_links():
    for source in files(LINK_SCOPE):
        base = pathlib.PurePosixPath(source).parent
        in_fence = False
        for number, line in enumerate(read(source).splitlines(), 1):
            if FENCE.match(line):
                in_fence = not in_fence
                continue
            if in_fence:
                continue
            prose = re.sub(r"`[^`]*`", "", line)
            targets = [m.group(1) for m in LINK.finditer(prose)]
            targets += [m.group(1) for m in [REFERENCE.match(prose)] if m]
            for value in HTML_LINK.findall(prose):
                targets += [part.strip().split(" ")[0] for part in value.split(",")]
            # This repository's files on GitHub, linked or written out.
            for match in REPO_FILE.finditer(line):
                check_target(source, number, match.group(1), match.group(2), match.group(0))
            for target in targets:
                if re.match(r"^[a-z][a-z0-9+.-]*:", target, re.I):
                    continue
                path, _, fragment = target.partition("#")
                path = path.split("?")[0]
                full = (base / path).as_posix() if path else source
                check_target(source, number, full, fragment, target)
    for source in files(REPO_LINK_SCOPE):
        for number, line in enumerate(read(source).splitlines(), 1):
            for match in REPO_FILE.finditer(line):
                check_target(source, number, match.group(1), match.group(2), match.group(0))


# ---------------------------------------------------------------- website


def dictionary_keys(path, block):
    text = read(path)
    start = text.find(f"{block}: {{")
    if start < 0:
        problem(f"{path}: no `{block}` dictionary")
        return set()
    depth, end = 0, start
    for end in range(text.index("{", start), len(text)):
        depth += {"{": 1, "}": -1}.get(text[end], 0)
        if depth == 0:
            break
    body = text[text.index("{", start) + 1 : end]
    return set(re.findall(r"^\s*'?([A-Za-z0-9_.\-]+)'?\s*:", body, re.M))


def check_website():
    every = [("repository", load_facts())]
    for path in files([SNAPSHOTS + "/*.json"]):
        facts = load_facts(path)
        name = pathlib.PurePosixPath(path).stem
        if facts["version"] != name:
            problem(f"{path}: the facts of {facts['version']}, not {name}")
        every.append((path, facts))
        check_snapshot_pins(path, facts)
    if len(every) == 1:
        problem(f"{SNAPSHOTS}/ has no facts of a published release")
    else:
        latest = max((facts["version"] for _, facts in every[1:]), key=version_key)
        baseline = read(BASELINE).strip()
        if baseline != f"v{latest}":
            problem(
                f"{BASELINE} is {baseline}, but the newest release facts are those of {latest}: after a "
                f"publication, add {SNAPSHOTS}/<version>.json and move the baseline together "
                "(docs/releasing.md, \"Public documents\")"
            )
    for block, field in [("moduleTexts", "modules"), ("pluginTexts", "bundledPlugins")]:
        wanted = set()
        for _, facts in every:
            wanted |= {item["id"] for item in facts[field]}
        for lang in ["en", "pl"]:
            path = f"website/src/i18n/{lang}.ts"
            keys = dictionary_keys(path, block)
            for missing in sorted(wanted - keys):
                problem(f"{path}: {block} has no text for {missing}, which the facts list")
            for stale in sorted(keys - wanted):
                problem(f"{path}: {block} has text for {stale}, which no facts list")


def check_snapshot_pins(path, facts):
    """A snapshot's bundled plugins are those the published release pinned."""
    pins = json.loads(read(RELEASED_PINS))
    records = [r for r in pins.get("releases", []) if r.get("release") == facts["version"]]
    if not records:
        problem(f"{path}: {RELEASED_PINS} has no pins of {facts['version']}")
        return
    snapshot = sorted((p["id"], p["version"]) for p in facts["bundledPlugins"])
    for record in records:
        pinned = sorted((p["id"], p["version"]) for p in record["plugins"])
        if pinned != snapshot:
            problem(
                f"{path}: bundled plugins {snapshot} differ from the published pins of "
                f"{facts['version']} ({record.get('platform')}): {pinned}"
            )


# ---------------------------------------------------------------- main

CHECKS = {
    "blocks": lambda: render(check_only=True),
    "versions": check_versions,
    "links": check_links,
    "website": check_website,
}


def main(argv):
    if not argv or argv[0] not in ("render", "check"):
        sys.exit(__doc__)
    if argv[0] == "render":
        render(check_only=False)
    else:
        only = argv[2].split(",") if len(argv) > 2 and argv[1] == "--only" else list(CHECKS)
        for name in only:
            if name not in CHECKS:
                sys.exit(f"unknown check {name}; one of {', '.join(CHECKS)}")
            before = len(problems)
            CHECKS[name]()
            print(f"{name}: {'ok' if len(problems) == before else f'{len(problems) - before} problem(s)'}")
    prefix = "::error::" if "GITHUB_ACTIONS" in os.environ else "error: "
    for message in problems:
        print(f"{prefix}{message}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
