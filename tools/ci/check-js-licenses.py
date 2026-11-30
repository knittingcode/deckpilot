#!/usr/bin/env python3
"""License compatibility of the desktop app's production npm dependencies.

    python3 -I tools/ci/check-js-licenses.py [--package DIR] [--policy deny.toml]
    python3 -I tools/ci/check-js-licenses.py --self-test

The packages are what `pnpm licenses list --prod --json` reports for DIR
(default apps/desktop; run after `pnpm install --frozen-lockfile`): every
package the shipped frontend can contain, development tools excluded. The
policy is the one cargo-deny applies to the Rust dependencies: the
`[licenses] allow` list of deny.toml (DeckPilot is Apache-2.0), so both
ecosystems follow one list. A package passes when its SPDX expression is
satisfied by that list (`A OR B`: one of them, `A AND B`: both, `A WITH E`:
the whole term listed, or A listed and E a known exception). Anything else
fails: a license outside the list, a missing or unparsable license
(pnpm's "Unknown", e.g. a package that is not installed), or a package
pnpm cannot read. Exceptions per package live in JS_EXCEPTIONS below, each
with its reason; none are needed today.

Prints one line per license with its packages, and the failures. Exits 1 on
a failure, 2 when pnpm or the policy cannot be read.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# License exceptions (SPDX `WITH` terms) that keep the license they modify
# permissive.
EXCEPTIONS = {"LLVM-exception"}

# package name -> (extra allowed SPDX ids, reason). Only for a license that
# is compatible for that package but not on the general list.
JS_EXCEPTIONS: dict[str, tuple[set[str], str]] = {}

# Legacy spellings of npm "license" fields, mapped to SPDX.
ALIASES = {
    "Apache 2.0": "Apache-2.0",
    "Apache2": "Apache-2.0",
    "BSD": "BSD-3-Clause",
    "MIT/X11": "MIT",
}


class ExpressionError(ValueError):
    pass


def tokens(expression: str) -> list[str]:
    out = re.findall(r"\(|\)|[^\s()]+", expression)
    if not out:
        raise ExpressionError("empty license")
    return out


def satisfied(expression: str, allowed: set[str]) -> bool:
    """Whether an SPDX expression is satisfied by the allowed ids.

    Grammar (precedence WITH > AND > OR): or := and ("OR" and)*;
    and := term ("AND" term)*; term := "(" or ")" | id ["WITH" id].
    Old slash-separated lists ("MIT/Apache-2.0") read as OR.
    """
    expression = ALIASES.get(expression.strip(), expression)
    if "/" in expression and " " not in expression.strip():
        expression = " OR ".join(expression.split("/"))
    toks = tokens(expression)
    pos = 0

    def peek() -> str | None:
        return toks[pos] if pos < len(toks) else None

    def take() -> str:
        nonlocal pos
        if pos >= len(toks):
            raise ExpressionError(f"incomplete license expression: {expression}")
        pos += 1
        return toks[pos - 1]

    def term() -> bool:
        tok = take()
        if tok == "(":
            value = either()
            if take() != ")":
                raise ExpressionError(f"unbalanced parentheses: {expression}")
            return value
        if tok in {")", "AND", "OR", "WITH"}:
            raise ExpressionError(f"unexpected {tok!r} in {expression}")
        if peek() == "WITH":
            take()
            exception = take()
            return f"{tok} WITH {exception}" in allowed or (tok in allowed and exception in EXCEPTIONS)
        return tok in allowed

    def both() -> bool:
        value = term()
        while peek() == "AND":
            take()
            value = term() and value
        return value

    def either() -> bool:
        value = both()
        while peek() == "OR":
            take()
            value = both() or value
        return value

    value = either()
    if pos != len(toks):
        raise ExpressionError(f"unexpected {toks[pos]!r} in {expression}")
    return value


def policy(path: Path) -> set[str]:
    with path.open("rb") as f:
        allow = tomllib.load(f).get("licenses", {}).get("allow")
    if not isinstance(allow, list) or not allow or not all(isinstance(a, str) for a in allow):
        raise ValueError(f"{path}: no [licenses] allow list")
    return set(allow)


def packages(directory: Path) -> dict[str, list[dict]]:
    result = subprocess.run(
        ["pnpm", "licenses", "list", "--prod", "--json"],
        cwd=directory,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(f"pnpm licenses list failed in {directory}: {result.stderr.strip()}")
    data = json.loads(result.stdout or "{}")
    if not isinstance(data, dict) or not data:
        raise RuntimeError(f"pnpm reported no production packages in {directory}")
    return data


def check(data: dict[str, list[dict]], allowed: set[str]) -> list[str]:
    failures = []
    for license_, entries in sorted(data.items()):
        named = sorted(
            ((f"{e.get('name')}@{','.join(e.get('versions') or [])}", e) for e in entries),
            key=lambda pair: pair[0],
        )
        print(f"{license_}: {len(named)} ({', '.join(name for name, _ in named)})")
        for name, entry in named:
            extra, _reason = JS_EXCEPTIONS.get(entry.get("name", ""), (set(), ""))
            try:
                ok = license_ != "Unknown" and satisfied(license_, allowed | extra)
            except ExpressionError as e:
                failures.append(f"{name}: {e}")
                continue
            if not ok:
                failures.append(f"{name}: license {license_!r} is not allowed by the policy (deny.toml [licenses] allow)")
    return failures


def self_test() -> int:
    allowed = {"MIT", "Apache-2.0", "ISC", "BSD-3-Clause"}
    cases = {
        "MIT": True,
        "GPL-3.0-only": False,
        "MIT OR GPL-3.0-only": True,
        "MIT AND GPL-3.0-only": False,
        "(MIT OR Apache-2.0) AND ISC": True,
        "(MIT OR GPL-2.0-only) AND (LGPL-2.1-only OR ISC)": True,
        "GPL-2.0-only AND MIT OR ISC": True,
        "Apache-2.0 WITH LLVM-exception": True,
        "GPL-2.0-only WITH Classpath-exception-2.0": False,
        "MIT/Apache-2.0": True,
        "Apache 2.0": True,
        "SEE LICENSE IN LICENSE.txt": False,
    }
    failed = 0
    for expression, expected in cases.items():
        try:
            got = satisfied(expression, allowed)
        except ExpressionError:
            got = False
        if got != expected:
            print(f"FAIL {expression!r}: {got}, expected {expected}")
            failed += 1
    for bad in ("", "MIT OR", "(MIT", "MIT)", "AND MIT"):
        try:
            satisfied(bad, allowed)
            print(f"FAIL {bad!r}: accepted")
            failed += 1
        except ExpressionError:
            pass
    data = {
        "MIT": [{"name": "a", "versions": ["1.0.0"]}],
        "Unknown": [{"name": "b", "versions": ["2.0.0"]}],
        "AGPL-3.0-only": [{"name": "c", "versions": ["3.0.0"]}],
    }
    failures = check(data, allowed)
    if len(failures) != 2 or not any(f.startswith("b@2.0.0") for f in failures) or not any(f.startswith("c@3.0.0") for f in failures):
        print(f"FAIL check(): {failures}")
        failed += 1
    print("self-test:", "failed" if failed else "ok")
    return 1 if failed else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--package", default=str(ROOT / "apps/desktop"))
    parser.add_argument("--policy", default=str(ROOT / "deny.toml"))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    try:
        allowed = policy(Path(args.policy))
        data = packages(Path(args.package))
    except (OSError, ValueError, RuntimeError) as e:
        print(f"::error::{e}", file=sys.stderr)
        return 2
    failures = check(data, allowed)
    for failure in failures:
        print(f"::error::{failure}", file=sys.stderr)
    if failures:
        print(f"{len(failures)} production package(s) with a license outside the policy", file=sys.stderr)
        return 1
    print(f"all {sum(len(v) for v in data.values())} production packages are under allowed licenses")
    return 0


if __name__ == "__main__":
    sys.exit(main())
