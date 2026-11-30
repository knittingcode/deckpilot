#!/usr/bin/env bash
# The configuration database schema a DeckPilot build supports
# (SqliteStore::supported_schema_version: the number of entries of
# MIGRATIONS in crates/deckpilot-storage/src/sqlite.rs):
#
#   tools/compat/schema-of.sh [<revision>]
#
# Without a revision, the working tree's. With one (e.g. a release tag), the
# file at that revision, which must be present locally. An entry starts at
# four spaces of indentation: a string literal or a crate::<module>::SCHEMA
# constant. Exits non-zero when the file cannot be read or holds none.
# tools/compat/matrix.sh compares the result for this commit with what its
# deckpilot-dev reports (`validation schema`), so a change of the layout
# fails there instead of counting wrongly.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
file=crates/deckpilot-storage/src/sqlite.rs
if [ $# -gt 0 ]; then
  source=$(git -C "$root" show "$1:$file")
else
  source=$(cat "$root/$file")
fi
count=$(awk '/^const MIGRATIONS: &\[&str\] = &\[/ { inside = 1; next }
             inside && /^\];/ { inside = 0 }
             inside && /^    (r#*"|"|crate::)/ { n++ }
             END { print n + 0 }' <<<"$source")
[ "$count" -gt 0 ] || { echo "no MIGRATIONS entries in $file${1:+ at $1}" >&2; exit 1; }
echo "$count"
