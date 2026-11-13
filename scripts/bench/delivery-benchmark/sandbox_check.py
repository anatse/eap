#!/usr/bin/env python3
"""The check of the sandboxes before a run (delivery-benchmark 3.1; REQ-DBM-002; DBM-D9).

A sandbox of a trial is a repository whose default branch is the BASE commit of the task plus exactly one commit that replaces only the
`.platform/` directory with the snapshot named in the run configuration. This checks that, through REST only, for every task of the set:

  1. the head of the default branch has exactly one parent and it is the base commit of the task;
  2. the diff of the head touches nothing outside `.platform/` (each file outside is named);
  3. `.platform/` at the head is the snapshot: the same digest of (path, blob) as `.platform/` at the snapshot reference;
  4. no other branch has a commit the default branch lacks (`ahead` > 0): such a history would put the solution within reach of the
     model. A branch that is only at or behind the default branch shows nothing new and is allowed.

The digest of the snapshot is printed, because it belongs to the pinned run configuration (DBM-D6).

NOT checked here, and printed as such by the command: that the run profile needs no policy approval and that the profiles of the arms
have the same tool list. The REST API does not expose either before a run exists (a profile document has neither; an approval need
shows only as a `human_gate` policy verdict of a real run, which `metric.py` counts as a human action).

Usage (the token is read from the environment, never printed):
  EGP_TOKEN=... python3 sandbox_check.py --base-url https://localhost:5173/api --set sets/v1.json --sandboxes sandboxes.json [--insecure]
where sandboxes.json is {"snapshot": {"repo": "<id>", "ref": "<commit>"}, "sandboxes": {"<task code>": "<sandbox repo id>"}}.
"""
import argparse
import base64
import hashlib
import json
import os
import ssl
import sys
import urllib.request
from pathlib import Path

PLATFORM = ".platform"


def tree_entries(get, repo, ref, path=PLATFORM):
    """`[(path, blob oid)]` of every file under `path` at `ref`, sorted."""
    entries = []
    for item in get(f"/repos/{repo}/tree?ref={ref}&path={path}"):
        full = f"{path}/{item['name']}"
        if item.get("is_dir"):
            entries.extend(tree_entries(get, repo, ref, full))
        else:
            entries.append((full, item["oid"]))
    return sorted(entries)


def digest_of(entries):
    return hashlib.sha256("".join(f"{path}\t{oid}\n" for path, oid in entries).encode()).hexdigest()


def snapshot_digest(get, repo, ref):
    return digest_of(tree_entries(get, repo, ref))


def check_sandbox(get, repo, base, expected_digest):
    """`{head, digest, findings}`; an empty `findings` is a sandbox that matches DBM-D9."""
    findings = []
    default = get(f"/repos/{repo}")["default_branch"]
    head = get(f"/repos/{repo}/commits?ref={default}&limit=1")["commits"][0]
    if head["parents"] != [base]:
        findings.append(f"у головы {head['oid']} родители {head['parents']}, нужен один: база {base}")
    outside = [file["path"] for file in get(f"/repos/{repo}/commits/{head['oid']}/diff")["files"] if not file["path"].startswith(f"{PLATFORM}/")]
    if outside:
        findings.append("коммит конфигурации меняет файлы вне .platform/: " + ", ".join(outside))
    digest = snapshot_digest(get, repo, head["oid"])
    if digest != expected_digest:
        findings.append(f".platform/ на голове не равен снимку: {digest} вместо {expected_digest}")
    ahead = [branch["name"] for branch in get(f"/repos/{repo}/branches") if not branch.get("is_default") and branch.get("ahead", 0) > 0]
    if ahead:
        findings.append("есть ветки с коммитами, которых нет в default: " + ", ".join(ahead))
    return {"head": head["oid"], "digest": digest, "findings": findings}


def check_all(get, tasks, sandboxes, snapshot):
    """Every task of the set against its sandbox. A task with no sandbox is a finding, not a skip."""
    expected = snapshot_digest(get, snapshot["repo"], snapshot["ref"])
    results = {}
    for task in tasks:
        repo = sandboxes.get(task["code"])
        results[task["code"]] = ({"head": None, "digest": None, "findings": ["песочница не задана в sandboxes.json"]} if repo is None
                                 else check_sandbox(get, repo, task["base"], expected))
    return {"snapshot_digest": expected, "results": results}


def not_checked():
    return ["профиль прогона не требует одобрения политики", "профили плеч имеют один список инструментов"]


class Rest:
    def __init__(self, base, token, insecure):
        self.base = base.rstrip("/")
        self.auth = "Basic " + base64.b64encode(f"git:{token}".encode()).decode()
        self.context = ssl._create_unverified_context() if insecure else None

    def __call__(self, path):
        request = urllib.request.Request(self.base + path, headers={"Authorization": self.auth})
        with urllib.request.urlopen(request, timeout=60, context=self.context) as response:
            return json.loads(response.read())


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base-url", required=True)
    parser.add_argument("--set", required=True)
    parser.add_argument("--sandboxes", required=True)
    parser.add_argument("--insecure", action="store_true")
    args = parser.parse_args(argv)
    token = os.environ.get("EGP_TOKEN")
    if not token:
        print("set EGP_TOKEN in the environment", file=sys.stderr)
        return 1
    tasks = json.loads(Path(args.set).read_text())["tasks"]
    config = json.loads(Path(args.sandboxes).read_text())
    report = check_all(Rest(args.base_url, token, args.insecure), tasks, config["sandboxes"], config["snapshot"])
    print(f"snapshot digest: {report['snapshot_digest']}")
    bad = 0
    for code, result in report["results"].items():
        print(f"{code}: {'ok' if not result['findings'] else 'REFUSED'} head={result['head']}")
        for finding in result["findings"]:
            print(f"  - {finding}")
        bad += bool(result["findings"])
    for line in not_checked():
        print(f"NOT CHECKED: {line}")
    return 2 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
