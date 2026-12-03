#!/usr/bin/env python3
"""Records the REST answers `sandbox_check.check_sandbox` reads, for real repositories of a live stand, into a fixture directory
(delivery-benchmark 3.1). Same recording rules as `record_chain_fixture.py`: every file is the body of one real GET.

Usage: PAT=... python3 record_sandbox_fixture.py --base https://localhost:5173/api --repo <id> --refs <ref>[,<ref>...] --out <dir> [--insecure]
For each ref it records the head listing, the diff of the head and the `.platform/` tree, so the checker can be run with that ref as
the default branch.
"""
import argparse
import json
import os
import sys

from record_chain_fixture import Recorder
import sandbox_check


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for name in ("base", "repo", "refs", "out"):
        parser.add_argument(f"--{name}", required=True)
    parser.add_argument("--insecure", action="store_true")
    args = parser.parse_args(argv)
    if not os.environ.get("PAT"):
        print("set PAT in the environment", file=sys.stderr)
        return 1
    rec = Recorder(args.base, os.environ["PAT"], args.out, args.insecure)
    rec.get(f"/repos/{args.repo}")
    rec.get(f"/repos/{args.repo}/branches")
    for ref in args.refs.split(","):
        head = rec.get(f"/repos/{args.repo}/commits?ref={ref}&limit=1")["commits"][0]
        rec.get(f"/repos/{args.repo}/commits/{head['oid']}/diff")
        sandbox_check.tree_entries(rec.get, args.repo, head["oid"])
    (rec.out / "index.json").write_text(json.dumps(rec.index, indent=1) + "\n")
    print(f"recorded {len(rec.index)} responses into {rec.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
