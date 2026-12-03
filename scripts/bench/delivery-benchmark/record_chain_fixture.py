#!/usr/bin/env python3
"""Records the REST answers that `chain.read_chain` reads, for one real task of a live stand, into a fixture directory
(delivery-benchmark 2.1, REQ-DBM-003..005).

The fixture is a recording, not a hand-written file: every file is the body of one real GET. The only change is the
cut of long strings (prompts, tool output) to CUT characters, with a marker, so a journal of megabytes stays a fixture.
Keys, numbers, booleans, nulls and list lengths are untouched. `index.json` maps each request path to its file.

Usage (the token is read from the environment, never printed):
  PAT=... python3 record_chain_fixture.py --base https://localhost:5173/api --repo <repo-id> --task <task-id> --out <dir>
"""
import argparse
import base64
import json
import os
import ssl
import sys
import urllib.request
from pathlib import Path

CUT = 160
MARK = "…[cut by the recorder]"


def cut_strings(value):
    if isinstance(value, str):
        return value if len(value) <= CUT else value[:CUT] + MARK
    if isinstance(value, list):
        return [cut_strings(item) for item in value]
    if isinstance(value, dict):
        return {key: cut_strings(item) for key, item in value.items()}
    return value


class Recorder:
    def __init__(self, base, token, out, insecure):
        self.base, self.out, self.index = base.rstrip("/"), Path(out), {}
        self.auth = "Basic " + base64.b64encode(f"git:{token}".encode()).decode()
        self.context = ssl._create_unverified_context() if insecure else None
        self.out.mkdir(parents=True, exist_ok=True)

    def get(self, path):
        request = urllib.request.Request(self.base + path, headers={"Authorization": self.auth})
        with urllib.request.urlopen(request, timeout=120, context=self.context) as response:
            body = json.loads(response.read())
        name = f"{len(self.index):03d}.json"
        (self.out / name).write_text(json.dumps(cut_strings(body), ensure_ascii=False, separators=(",", ":")) + "\n")
        self.index[path] = name
        return body

    def pages(self, path, items_key):
        after, out = None, []
        while True:
            body = self.get(path if after is None else f"{path}?after_seq={after}")
            out.extend(body.get(items_key) or [])
            after = body.get("next_after_seq")
            if after is None:
                return out


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--base", required=True)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--task", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--insecure", action="store_true", help="accept the self-signed certificate of a local stand")
    args = parser.parse_args(argv)
    token = os.environ.get("PAT")
    if not token:
        print("set PAT in the environment", file=sys.stderr)
        return 1
    rec, repo, task = Recorder(args.base, token, args.out, args.insecure), args.repo, args.task
    rec.get(f"/repos/{repo}/tasks/{task}")
    attempts = rec.get(f"/repos/{repo}/tasks/{task}/attempts")
    rec.pages(f"/repos/{repo}/tasks/{task}/history", "events")
    for chain in attempts["chains"]:
        for run in chain:
            rec.get(f"/repos/{repo}/agent-runs/{run['id']}")
            rec.get(f"/repos/{repo}/agent-runs/{run['id']}/policy-evaluations")
            rec.pages(f"/repos/{repo}/agent-runs/{run['id']}/journal", "entries")
    (rec.out / "index.json").write_text(json.dumps(rec.index, indent=1) + "\n")
    print(f"recorded {len(rec.index)} responses into {rec.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
