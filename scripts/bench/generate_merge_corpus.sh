#!/bin/sh
# Builds the P2-0/P2-1/P2-2 merge-correctness corpus: a bare repo at $1
# (default ./bench-data/merge-corpus.git) with these named scenarios:
#
#   clean/{base,ours,theirs}      -- disjoint files changed, no conflict
#   conflict/{base,ours,theirs}   -- the same line changed both sides
#   crisscross/{base,ours,theirs} -- ours/theirs have TWO merge-bases,
#                                    neither an ancestor of the other,
#                                    exercising git's "virtual ancestor
#                                    consolidation" path (git merge-tree's
#                                    own docs name this explicitly), not
#                                    just the single-common-ancestor case
#   rebase-base/rebase-upstream/rebase-branch -- a linear, multi-commit
#                                    (P2-2) rebase scenario: rebase-branch
#                                    has TWO commits on top of rebase-base
#                                    touching a file rebase-upstream never
#                                    touches, so replaying rebase-branch
#                                    onto rebase-upstream (`upstream` =
#                                    rebase-base, the fork point) is
#                                    conflict-free and exercises a real
#                                    multi-commit sequential replay, not
#                                    just a single cherry-pick step
#
# P2-0's own tests use lighter in-process `run_git` fixtures for speed;
# this script exists so P2-1 can bench gitoxide's merge machinery against
# the *identical* corpus the git-binary path was proven correct against,
# rather than a second, independently-constructed one that might not
# stress the same cases. Idempotent: refuses to clobber an existing
# target, matching generate_corpus.sh's own convention.
#
# Usage: ./scripts/bench/generate_merge_corpus.sh [target-dir]

set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
TARGET="${1:-$SCRIPT_DIR/../../bench-data/merge-corpus.git}"

if [ -e "$TARGET" ]; then
  echo "refusing to overwrite existing $TARGET -- remove it first if you want a fresh corpus" >&2
  exit 1
fi

mkdir -p "$(dirname "$TARGET")"
git init --bare --initial-branch=main "$TARGET" >&2

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

git clone -q "$TARGET" "$WORK"
cd "$WORK"
git config user.email "corpus@example.com"
git config user.name "Merge Corpus"

commit() {
  # commit <message>
  git add -A >/dev/null
  git commit -q -m "$1" >/dev/null
}

# --- clean: disjoint files, no conflict possible ---
git checkout -q --orphan clean-base
git rm -rfq --ignore-unmatch . >/dev/null
printf 'base\n' > shared.txt
commit "clean: base"
git checkout -q -b clean-ours
printf 'ours-only\n' > ours.txt
commit "clean: ours adds ours.txt"
git checkout -q -b clean-theirs clean-base
printf 'theirs-only\n' > theirs.txt
commit "clean: theirs adds theirs.txt"

# --- conflict: both sides edit the same line of the same file ---
git checkout -q --orphan conflict-base
git rm -rfq --ignore-unmatch . >/dev/null
printf 'line one\nline two\nline three\n' > f.txt
commit "conflict: base"
git checkout -q -b conflict-ours
printf 'line one\nOURS changed line two\nline three\n' > f.txt
commit "conflict: ours changes line two"
git checkout -q -b conflict-theirs conflict-base
printf 'line one\nTHEIRS changed line two\nline three\n' > f.txt
commit "conflict: theirs changes line two"

# --- crisscross: two INDEPENDENT merge-bases, neither an ancestor of the
# other. The construction that actually produces this (verified by
# running `git merge-base --all` against the result, not assumed):
#   1. two branches diverge from one real base
#   2. EACH side merges the OTHER's *original, pre-merge* tip -- captured
#      as a bare SHA before either merge happens, not the branch name
#      (which the first merge would otherwise advance out from under the
#      second one, collapsing the crisscross into a plain fast-forward
#      chain -- this is exactly the bug the first cut of this script had,
#      caught by checking `git merge-base --all` returned only one
#      commit instead of two, not assumed correct from the shell logic
#      alone). ---
git checkout -q --orphan crisscross-base
git rm -rfq --ignore-unmatch . >/dev/null
printf 'base\n' > f.txt
printf 'base\n' > g.txt
commit "crisscross: base"

git checkout -q -b crisscross-ours-orig
printf 'ours change to f\n' > f.txt
commit "crisscross: ours changes f"
OURS_ORIG="$(git rev-parse HEAD)"

git checkout -q -b crisscross-theirs-orig crisscross-base
printf 'theirs change to g\n' > g.txt
commit "crisscross: theirs changes g"
THEIRS_ORIG="$(git rev-parse HEAD)"

git checkout -q -b crisscross-ours crisscross-ours-orig
git merge -q --no-edit "$THEIRS_ORIG" -m "crisscross: ours merges theirs' original tip"

git checkout -q -b crisscross-theirs crisscross-theirs-orig
git merge -q --no-edit "$OURS_ORIG" -m "crisscross: theirs merges ours' original tip"

# --- rebase: rebase-branch's two commits (touching h.txt) replay
# cleanly onto rebase-upstream's own one new commit (touching a
# different file, upstream.txt) -- the fork point (rebase-base) is what
# `rebase`'s own `upstream` parameter names, not a branch anyone stays on. ---
git checkout -q --orphan rebase-base
git rm -rfq --ignore-unmatch . >/dev/null
printf 'base\n' > h.txt
commit "rebase: base"

git checkout -q -b rebase-upstream
printf 'upstream change\n' > upstream.txt
commit "rebase: upstream adds upstream.txt"

git checkout -q -b rebase-branch rebase-base
printf 'branch change 1\n' > h.txt
commit "rebase: branch commit 1"
printf 'branch change 2\n' >> h.txt
commit "rebase: branch commit 2"

git push -q origin clean-base clean-ours clean-theirs \
             conflict-base conflict-ours conflict-theirs \
             crisscross-base crisscross-ours crisscross-theirs \
             rebase-base rebase-upstream rebase-branch
git symbolic-ref HEAD refs/heads/clean-base
git -C "$TARGET" symbolic-ref HEAD refs/heads/clean-base

# Verified, not assumed: the crisscross branches must have exactly two
# merge-bases, neither dominating the other.
base_count="$(git merge-base --all crisscross-ours crisscross-theirs | wc -l)"
if [ "$base_count" -ne 2 ]; then
  echo "generate_merge_corpus.sh: crisscross scenario has $base_count merge-base(s), expected 2 -- the construction is broken" >&2
  exit 1
fi

echo "merge corpus built at $TARGET" >&2
git -C "$TARGET" for-each-ref --format='%(refname:short) %(objectname)' >&2
