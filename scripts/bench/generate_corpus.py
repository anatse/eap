#!/usr/bin/env python3
"""Emits a `git fast-import` stream that builds a synthetic, reproducible
large repo — PFIX-5 (tasks/phase-fix-architecture-alignment.md), the
storage/plumbing bench for ARCHITECTURE.md §9's #1-ranked risk ("bridging
gitoxide onto RepositoryStorage cleanly" on a realistically large repo),
which P0-7's spike explicitly did not exercise (a one-commit repo).

Deliberately synthetic, not a downloaded real-world repo: reproducible
without a network dependency, and the exact shape (commit count, blob
size, file layout) is a parameter this script controls directly rather
than whatever a scraped mirror happens to be today.

Deterministic: a fixed PRNG seed means the same `--commits`/`--seed`
always produces byte-identical history — so numbers recorded in
tasks/phase-fix-context.md from one run are reproducible by a later
session, not a one-off snapshot.

Usage:
    python3 generate_corpus.py --commits 50000 [--files 400] [--blob-kb 30] \
        | git -C /path/to/repo.git fast-import
"""

import argparse
import random
import sys
import time


def build_stream(commits: int, files: int, blob_kb: int, seed: int, out) -> None:
    rng = random.Random(seed)
    author = "Bench Corpus <bench@example.com>"
    epoch = 1_700_000_000  # arbitrary fixed base, reproducible timestamps

    # A fixed set of `files` paths spread across a handful of directories,
    # so the tree has real breadth (subtrees to walk), not one flat dir.
    dirs = ["src", "lib", "pkg", "internal", "vendor"]
    paths = [f"{dirs[i % len(dirs)]}/mod_{i // len(dirs):04d}/file_{i:05d}.dat" for i in range(files)]

    blob_bytes = blob_kb * 1024
    mark = 0

    for i in range(commits):
        path = paths[i % files]
        # Pseudo-random, seeded content — real bytes (not a repeated
        # pattern that would compress to near-nothing), but reproducible.
        content = rng.randbytes(blob_bytes)

        mark += 1
        out.write(f"blob\nmark :{mark}\ndata {len(content)}\n".encode())
        out.write(content)
        out.write(b"\n")

        commit_mark = mark + commits + 1  # marks for commits live in a disjoint range
        ts = epoch + i * 60  # one commit per minute of synthetic history
        out.write(
            (
                f"commit refs/heads/main\n"
                f"mark :{commit_mark}\n"
                f"author {author} {ts} +0000\n"
                f"committer {author} {ts} +0000\n"
                f"data {len(f'commit {i}'.encode())}\n"
                f"commit {i}\n"
            ).encode()
        )
        if i == 0:
            out.write(f"deleteall\n".encode())
        else:
            out.write(f"from :{commit_mark - 1}\n".encode())
        out.write(f"M 100644 :{mark} {path}\n".encode())
        out.write(b"\n")

        if i % 5000 == 0:
            print(f"  ...{i}/{commits} commits generated", file=sys.stderr)

    out.write(b"done\n")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--commits", type=int, default=50_000, help="number of commits (PFIX-5 DoD: >=50000)")
    parser.add_argument("--files", type=int, default=400, help="distinct file paths churned across commits")
    parser.add_argument("--blob-kb", type=int, default=30, help="new/changed content per commit, in KiB")
    parser.add_argument("--seed", type=int, default=20260727, help="PRNG seed, for reproducibility")
    args = parser.parse_args()

    approx_bytes = args.commits * args.blob_kb * 1024
    print(
        f"generating {args.commits} commits, ~{args.blob_kb}KiB new content each "
        f"(~{approx_bytes / (1024**3):.2f} GiB uncompressed) across {args.files} files, seed={args.seed}",
        file=sys.stderr,
    )
    started = time.monotonic()
    build_stream(args.commits, args.files, args.blob_kb, args.seed, sys.stdout.buffer)
    print(f"stream generation took {time.monotonic() - started:.1f}s", file=sys.stderr)


if __name__ == "__main__":
    main()
