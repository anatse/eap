#!/usr/bin/env python3
"""Creates the sandboxes of a benchmark set version on a stand (delivery-benchmark 3.1; REQ-DBM-002; DBM-D9).

For every task of the set it creates the repository `dbm-<version>-<code>` (if absent) and pushes to its `main`: the base commit of the
task, which is taken from the existing base-only repository `ab-<code>`, plus ONE commit that replaces only `.platform/` with the
snapshot taken from `--snapshot-ref` of the platform repository's checkout. Nothing is overwritten: a sandbox whose `main` already
holds something else is reported and left alone. Run `sandbox_check.py` afterwards; it, not this script, says whether a sandbox is right.

Usage (the token is read from the environment, never printed):
  EGP_TOKEN=... python3 make_sandboxes.py --base-url https://localhost:5173/api --git-url ssh://git@127.0.0.1:2233/unclaimed \
      --org <org id> --set sets/v1.json --checkout <platform checkout> --snapshot-ref <commit> [--insecure]
"""
import argparse
import base64
import json
import os
import shutil
import ssl
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

IDENTITY = ["-c", "user.name=delivery-benchmark", "-c", "user.email=delivery-benchmark@platform.local"]


def git(*args, cwd=None):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


class Rest:
    def __init__(self, base, token, insecure):
        self.base = base.rstrip("/")
        self.auth = "Basic " + base64.b64encode(f"git:{token}".encode()).decode()
        self.context = ssl._create_unverified_context() if insecure else None

    def call(self, method, path, body=None):
        request = urllib.request.Request(self.base + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                         headers={"Authorization": self.auth, "Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=120, context=self.context) as response:
            return json.loads(response.read() or b"null")


def remote_main(url):
    out = subprocess.run(["git", "ls-remote", url, "refs/heads/main"], capture_output=True, text=True)
    return out.stdout.split()[0] if out.returncode == 0 and out.stdout.strip() else None


def make(rest, args, task):
    code, base = task["code"], task["base"]
    name, source = f"dbm-{args.version}-{code}", f"{args.git_url}/ab-{code}.git"
    target = f"{args.git_url}/{name}.git"
    existing = remote_main(target)
    if existing is not None:
        return f"{name}: exists, main is {existing}, left alone"
    if not any(repo["path"] == name for repo in rest.call("GET", "/repos")):
        rest.call("POST", "/repos", {"path": name, "org_id": args.org})
    with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR")) as work:
        work = Path(work) / "sandbox"
        git("clone", "-q", "--single-branch", "--branch", "main", source, str(work))
        head = git("rev-parse", "HEAD", cwd=work)
        if head != base:
            return f"{name}: REFUSED, main of ab-{code} is {head}, not the base {base}"
        shutil.rmtree(work / ".platform", ignore_errors=True)
        archive = subprocess.run(["git", "archive", args.snapshot_ref, ".platform"], cwd=args.checkout, check=True, capture_output=True).stdout
        subprocess.run(["tar", "-x", "-C", str(work)], input=archive, check=True)
        git("add", "-A", ".platform", cwd=work)
        git(*IDENTITY, "commit", "-q", "-m", f"bench: .platform snapshot of {args.snapshot_ref[:12]}", cwd=work)
        git("push", "-q", target, "HEAD:refs/heads/main", cwd=work)
        return f"{name}: created, main is {git('rev-parse', 'HEAD', cwd=work)}"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for flag in ("base-url", "git-url", "org", "set", "checkout", "snapshot-ref"):
        parser.add_argument(f"--{flag}", required=True)
    parser.add_argument("--insecure", action="store_true")
    args = parser.parse_args(argv)
    token = os.environ.get("EGP_TOKEN")
    if not token:
        print("set EGP_TOKEN in the environment", file=sys.stderr)
        return 1
    doc = json.loads(Path(args.set).read_text())
    args.version = doc["version"]
    rest = Rest(args.base_url, token, args.insecure)
    refused = False
    for task in doc["tasks"]:
        line = make(rest, args, task)
        print(line)
        refused |= "REFUSED" in line
    return 2 if refused else 0


if __name__ == "__main__":
    sys.exit(main())
