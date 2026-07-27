#!/bin/sh
# Builds the PFIX-5 bench corpus: a bare repo at $1 (default
# ./bench-data/corpus.git) with >=50000 commits and >=1GB of content,
# via generate_corpus.py's fast-import stream. Idempotent: refuses to
# clobber an existing target, matching the "reproducible, not
# regenerated-by-accident" intent — remove the target dir first if you
# want a fresh one.
#
# Usage: ./scripts/bench/generate_corpus.sh [target-dir] [--commits N] [--files N] [--blob-kb N]

set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
TARGET="${1:-$SCRIPT_DIR/../../bench-data/corpus.git}"
shift 2>/dev/null || true

if [ -e "$TARGET" ]; then
  echo "refusing to overwrite existing $TARGET — remove it first if you want a fresh corpus" >&2
  exit 1
fi

mkdir -p "$(dirname "$TARGET")"
git init --bare --initial-branch=main "$TARGET" >&2

python3 "$SCRIPT_DIR/generate_corpus.py" "$@" | git -C "$TARGET" fast-import

echo "corpus built at $TARGET" >&2
du -sh "$TARGET" >&2
git -C "$TARGET" rev-list --count main >&2
