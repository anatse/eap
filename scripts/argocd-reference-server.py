#!/usr/bin/env python3
"""Reference ArgoCD double (P2-12, ARCHITECTURE.md §4.2a).

**Not real ArgoCD, and not pretending to be.** Recorded in
tasks/phase-2-context.md's P2-12 scope entry: this sandbox has no
Kubernetes cluster (no kubectl/k3s/k3d/minikube/kind), and a real
GitOps sync needs a real cluster to sync into -- so this stands in for
the *seam* the task's own DoD cares about (manifest-repo push -> sync
-> check-run posted), not for ArgoCD's own reconciliation loop. The
same two-tier reference-double pattern as
scripts/task-tracker-reference-server.py and
scripts/webhook-receiver-example.py: a real HTTP server, real HMAC
verification over the exact raw body (the same GitHub/GitLab
X-Hub-Signature-256 convention apps/server::webhooks signs with -- see
webhook-receiver-example.py's own doc for why verifying over
*re-parsed* JSON instead of the raw bytes is a classic way to make
signature checking silently pass on tampered data), a real `git clone`
of the pushed commit via a real PAT, and a real check: every YAML file
under the repo's `manifests/` directory (real ArgoCD's own convention
for "the directory an Application tracks") must actually parse as YAML,
the same class of static check a real `kubectl apply --dry-run=client`
would fail on first. That check's real pass/fail becomes the reported
check run's real conclusion -- not a hardcoded value.

Usage:
    python3 scripts/argocd-reference-server.py \
        --port 9400 --webhook-secret <secret> \
        --platform-base <url> --platform-pat <pat>

Then register it as a webhook (apps/server P1-14):
    curl -X POST <platform-base>/repos/<repo-id>/webhooks \
      -H "Authorization: Bearer <token>" -H "content-type: application/json" \
      -d '{"url": "http://127.0.0.1:9400/webhook", "secret": "<secret>"}'
"""

import argparse
import base64
import hashlib
import hmac
import http.server
import json
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import parse_qs, urlparse

try:
    import yaml
except ImportError:
    print("this reference double needs PyYAML (pip install pyyaml)", file=sys.stderr)
    sys.exit(1)


def run_git(args, cwd):
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True)


def validate_manifests(repo_dir: Path):
    """Real YAML syntax validation of every file under manifests/ -- the
    honest stand-in for "would be handed to kubectl apply", per this
    script's own module doc. Returns (ok, summary, checked_files)."""
    manifests_dir = repo_dir / "manifests"
    if not manifests_dir.is_dir():
        return True, "no manifests/ directory present, nothing to sync", []

    checked = []
    errors = []
    for path in sorted(manifests_dir.rglob("*.yml")) + sorted(manifests_dir.rglob("*.yaml")):
        rel = str(path.relative_to(repo_dir))
        checked.append(rel)
        try:
            list(yaml.safe_load_all(path.read_text()))
        except yaml.YAMLError as e:
            errors.append(f"{rel}: {e}")

    if not checked:
        return True, "manifests/ directory present but empty, nothing to sync", []
    if errors:
        return False, f"{len(errors)} of {len(checked)} manifest(s) failed to parse: " + "; ".join(errors), checked
    return True, f"{len(checked)} manifest(s) synced: {', '.join(checked)}", checked


class Handler(http.server.BaseHTTPRequestHandler):
    webhook_secret: bytes = b""
    platform_base: str = ""
    platform_pat: str = ""

    def do_POST(self):
        if urlparse(self.path).path != "/webhook":
            self.send_response(404)
            self.end_headers()
            return

        length = int(self.headers.get("Content-Length", "0"))
        raw_body = self.rfile.read(length)

        signature_header = self.headers.get("X-Hub-Signature-256", "")
        expected = "sha256=" + hmac.new(self.webhook_secret, raw_body, hashlib.sha256).hexdigest()
        if not hmac.compare_digest(signature_header, expected):
            print(f"REJECTED: signature mismatch (got {signature_header!r})")
            self.send_response(401)
            self.end_headers()
            return

        event = json.loads(raw_body)
        repo_id = event.get("repo")
        ref_name = event.get("ref", "")
        new_sha = event.get("new", "")

        if not ref_name.startswith("refs/heads/") or new_sha == "0" * 40:
            print(f"skipping non-branch or deletion ref {ref_name!r}")
            self.send_response(200)
            self.end_headers()
            return

        try:
            self.sync(repo_id, new_sha, self.repo_address_from_query())
        except Exception as e:
            print(f"sync failed unexpectedly: {e}")

        self.send_response(200)
        self.end_headers()

    def repo_address_from_query(self):
        qs = parse_qs(urlparse(self.path).query)
        return qs.get("repoAddress", [""])[0]

    def sync(self, repo_id: str, new_sha: str, repo_address: str):
        work = Path(tempfile.mkdtemp(prefix="argocd-ref-"))
        try:
            clone_url = f"{self.platform_base}/{repo_address}.git".replace("://", f"://git:{self.platform_pat}@", 1)
            print(f"cloning {repo_address} at {new_sha}")
            run_git(["clone", "-q", clone_url, "work"], cwd=work)
            repo_dir = work / "work"
            run_git(["fetch", "-q", "origin"], cwd=repo_dir)
            run_git(["checkout", "-q", new_sha], cwd=repo_dir)

            ok, summary, checked = validate_manifests(repo_dir)
            conclusion = "success" if ok else "failure"
            print(f"sync {conclusion}: {summary}")
            self.report_check_run(repo_id, new_sha, conclusion, summary, checked)
        finally:
            shutil.rmtree(work, ignore_errors=True)

    def report_check_run(self, repo_id: str, sha: str, conclusion: str, summary: str, checked):
        auth = base64.b64encode(f"git:{self.platform_pat}".encode()).decode()
        body = json.dumps({
            "context": "argocd/sync",
            "status": "completed",
            "conclusion": conclusion,
            # No target_url: there is no real ArgoCD UI behind this
            # double to link to -- omitted rather than fabricated,
            # matching this script's own "not pretending to be real
            # ArgoCD" doc.
            "details_json": {"summary": summary, "manifests": checked},
        }).encode()
        req = urllib.request.Request(
            f"{self.platform_base}/repos/{repo_id}/commits/{sha}/check-runs",
            data=body,
            method="POST",
            headers={"Authorization": f"Basic {auth}", "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req) as resp:
                print(f"reported {conclusion} for {sha}: HTTP {resp.status}")
        except urllib.error.HTTPError as e:
            print(f"failed to report check run: HTTP {e.code} {e.read().decode(errors='replace')}")

    def log_message(self, format, *args):
        pass  # quiet by default; the do_POST/sync prints are enough


def main():
    # Redirected to a log file (as the demo scenario does), stdout is
    # block-buffered by default -- a print() can sit unflushed until the
    # process exits cleanly, which a `kill` signal skips. Line-buffer it
    # so a log grep run while this process is still alive sees output
    # promptly, matching every other print() in this script being relied
    # on for real-time diagnosis, not just eventual output.
    sys.stdout.reconfigure(line_buffering=True)

    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=9400)
    parser.add_argument("--webhook-secret", required=True)
    parser.add_argument("--platform-base", required=True, help="platform base URL as reached from this process")
    parser.add_argument("--platform-pat", required=True)
    args = parser.parse_args()

    Handler.webhook_secret = args.webhook_secret.encode("utf-8")
    Handler.platform_base = args.platform_base.rstrip("/")
    Handler.platform_pat = args.platform_pat

    server = http.server.HTTPServer(("127.0.0.1", args.port), Handler)
    print(f"argocd reference double listening on http://127.0.0.1:{args.port}/webhook (Ctrl+C to stop)")
    server.serve_forever()


if __name__ == "__main__":
    main()
