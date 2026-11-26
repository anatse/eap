#!/usr/bin/env python3
"""The baseline run of the delivery benchmark (delivery-benchmark 4.1; REQ-DBM-002, REQ-DBM-005, REQ-DBM-006; DBM-D6, DBM-D8, DBM-D10).

One command runs a version of the set: `baseline.py run` pins the configuration, then for every slot (task code x repeat, repeat outermost so
that an interruption leaves whole repeats) creates ONE task in the sandbox of the task, waits for the chain to settle, snapshots the worker
image digest of every run while its pod is alive, and asks the evaluator about the result of the last attempt. The same command, run again,
continues: a task is looked up by its marker before it is created, so no slot ever has two tasks (REQ-DBM-006).

State is a ledger of JSON lines. It records only what the run did (task ids, digests read from pods, the evaluator's verdict). The numbers
are never read from it: `report` reads the tasks, runs, journals and history from the platform by task id (DBM-D5) and counts them with
`metric` and `config`.

Stops (DBM-D10), both exit 3 with the reason, resumable by a new decision of the user: the credit of the first six trials above 200, or the
credit of the whole run above 600. A trial whose chain does not settle by the trial deadline is recorded "no terminal" and the run goes on
(REQ-DBM-005). Nothing here retries a trial: a trial is repeated only by a person, and only if the platform created no task, run or Job.

`Platform` is the REST side; tests use a stand-in of the same interface.
"""
import argparse
import base64
import hashlib
import json
import os
import re
import ssl
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

import chain
import config
import metric

EXIT_OK, EXIT_BAD_INPUT, EXIT_STOPPED = 0, 1, 3
FIRST_TRIALS, FIRST_TRIALS_CREDIT_LIMIT, RUN_CREDIT_LIMIT = 6, 200.0, 600.0
PUBLISHED = re.compile(r"published commit ([0-9a-f]{40}) in (agent/managed/[0-9a-f-]+)")


def slots_of(codes, repeats):
    """Repeat outermost: an interruption leaves complete repeats of the set, not all repeats of the first tasks."""
    return [f"{code}|{rep}" for rep in range(1, repeats + 1) for code in codes]


def marker_of(slot, prefix="dbm"):
    """The opaque marker a slot's task is found by. `prefix` separates two runs of the same slot in one repository --
    a paired A/B comparison of two arm profiles over the same task needs two tasks, not one adopted twice."""
    return "[" + prefix + "-" + hashlib.sha1(slot.encode()).hexdigest()[:8] + "]"


def read_ledger(path):
    return [json.loads(line) for line in Path(path).read_text().splitlines() if line.strip()] if Path(path).exists() else []


def append(path, event):
    with open(path, "a") as handle:
        handle.write(json.dumps(event, sort_keys=True) + "\n")
        handle.flush()
        os.fsync(handle.fileno())


WAITING_HUMAN = "waiting_human"


def settled(history, last_run):
    """The chain of a trial is over when its last attempt is terminal and the history holds no retry scheduled after that run finished."""
    if last_run["status"] not in chain.TERMINAL:
        return False
    finished = [e["seq"] for e in history if e.get("kind") == "run_finished" and e.get("run_id") == last_run["id"]]
    after = finished[-1] if finished else -1
    return not any(e.get("kind") == "retry_scheduled" and e["seq"] > after for e in history)


def result_of(last_attempt):
    """`(sha, branch)` the run published, from what the platform recorded in the summary of the last attempt; `(None, None)` if it published nothing."""
    found = PUBLISHED.search(last_attempt.get("summary") or "")
    return (found.group(1), found.group(2)) if found else (None, None)


class Platform:
    def __init__(self, base, token, insecure=False):
        self.base, self.token = base.rstrip("/"), token
        self.auth = "Basic " + base64.b64encode(f"git:{token}".encode()).decode()
        self.context = ssl._create_unverified_context() if insecure else None

    def call(self, method, path, body=None):
        request = urllib.request.Request(self.base + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                         headers={"Authorization": self.auth, "Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=120, context=self.context) as response:
            return json.loads(response.read() or b"null")

    def get(self, path):
        return self.call("GET", path)

    def find_task(self, repo, marker):
        return next((task["id"] for task in self.get(f"/repos/{repo}/tasks") if marker in task.get("title", "") and task.get("status") != "cancelled"), None)

    def mcp_post(self, body, session):
        """One JSON-RPC message to `/mcp`; `(session id, the answer message or None)`. The answer comes as one server-sent event."""
        headers = {"Authorization": "Bearer " + self.token, "Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
        if session:
            headers["mcp-session-id"] = session
        request = urllib.request.Request(self.base + "/mcp", method="POST", data=json.dumps(body).encode(), headers=headers)
        with urllib.request.urlopen(request, timeout=120, context=self.context) as response:
            session = response.headers.get("mcp-session-id") or session
            text = response.read().decode()
        messages = [json.loads(line[6:]) for line in text.splitlines() if line.startswith("data: {")]
        return session, next((m for m in messages if m.get("id") == body.get("id")), None) if "id" in body else None

    def create_task(self, repo, title, description, tags, change_id):
        """REST cannot attach a repository change to a task and the managed controller refuses a task without one
        (seen on the stand, 2026-11-13), so tasks are created through the MCP tool, which can."""
        if getattr(self, "session", None) is None:
            self.session, _ = self.mcp_post({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "dbm-baseline", "version": "1"}}}, None)
            self.mcp_post({"jsonrpc": "2.0", "method": "notifications/initialized"}, self.session)
        arguments = {"repo_id": repo, "title": title, "description": description, "skill_tags": tags, "repository_change_id": change_id}
        _, answer = self.mcp_post({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "create_task", "arguments": arguments}}, self.session)
        result = (answer or {}).get("result") or {}
        text = "".join(part.get("text", "") for part in result.get("content", []))
        if result.get("isError") or not answer or "result" not in answer:
            raise RuntimeError(f"create_task was refused: {text or answer}")
        return json.loads(text)["id"]

    def attempts(self, repo, task_id):
        """`(history, main chain of runs)` with no journal read: cheap enough to poll."""
        history = chain.pages(self.get, f"/repos/{repo}/tasks/{task_id}/history", "events")
        chains = [chain.in_chain_order(c) for c in self.get(f"/repos/{repo}/tasks/{task_id}/attempts")["chains"]]
        main = min(chains, key=lambda c: c[0]["created_at"]) if chains else []
        return history, main, [run for c in chains for run in c]

    def pod_digest(self, run_id):
        return config.pod_image_digest(run_id)


def trial_task(texts, code, slot, prefix="dbm"):
    entry = texts["tasks"][code]
    return f"{marker_of(slot, prefix)} {entry['title']}", entry["description"]


def ensure_task(platform, ledger, slot, repo, title, description, tags, change_id, prefix="dbm"):
    """The slot's task: the ledger's, else one found by its marker (a process died between the platform and the ledger), else a new one."""
    for event in read_ledger(ledger):
        if event["slot"] == slot and event["event"] == "task":
            return event["task_id"]
    task_id = platform.find_task(repo, marker_of(slot, prefix)) or platform.create_task(repo, title, description, tags, change_id)
    append(ledger, {"slot": slot, "event": "task", "task_id": task_id, "repo": repo})
    return task_id


def await_chain(platform, ledger, slot, repo, task_id, deadline, poll, clock=time.monotonic, sleep=time.sleep, grace=180.0):
    """Poll until the chain settles or the deadline passes, snapshotting each run's image digest once while its pod may still exist.
    A chain counts as settled only when the same last run has been seen settled for `grace` seconds: the retry is scheduled a few seconds
    after the failure is recorded (seen live), so one look at the record cannot tell a final failure from one that is about to be retried."""
    stable = None  # (run id, when it was first seen settled)
    taken = {e["run"] for e in read_ledger(ledger) if e["slot"] == slot and e["event"] == "digest"}
    while True:
        history, main, every = platform.attempts(repo, task_id)
        for run in every:
            if run["id"] not in taken and run["status"] != "created":  # a run that never started has no pod
                append(ledger, {"slot": slot, "event": "digest", "run": run["id"], "digest": platform.pod_digest(run["id"])})
                taken.add(run["id"])
        if main and settled(history, main[-1]):
            if stable is None or stable[0] != main[-1]["id"]:
                stable = (main[-1]["id"], clock())
            if clock() - stable[1] >= grace:
                return True
        elif main and main[-1]["status"] == WAITING_HUMAN:
            # The agent stopped and asked a person; nobody answers inside a baseline, so the trial is recorded "no terminal" (REQ-DBM-005)
            # once the wait has outlived the grace, not after the whole trial deadline.
            if stable is None or stable[0] != main[-1]["id"]:
                stable = (main[-1]["id"], clock())
            if clock() - stable[1] >= grace:
                return False
        else:
            stable = None
        if clock() >= deadline:
            return False
        sleep(poll)


def credit_of(platform, repo, task_id):
    return chain.read_chain(platform.get, repo, task_id)["credit"]["known"]


def run(args, platform, texts, set_doc, sandboxes, evaluate, clock=time.monotonic, sleep=time.sleep):
    codes = args.tasks or [task["code"] for task in set_doc["tasks"]]
    missing = [code for code in codes if code not in sandboxes or code not in texts["tasks"]]
    if missing:
        print(f"no sandbox or task text for: {', '.join(missing)}", file=sys.stderr)
        return EXIT_BAD_INPUT
    unchanged = [code for code in codes if sandboxes[code] not in args.changes]
    if unchanged:
        print(f"no repository change for the sandbox of: {', '.join(unchanged)}", file=sys.stderr)
        return EXIT_BAD_INPUT
    config.pin(args.config, json.loads(Path(args.config_input).read_text()))  # before the first slot, once
    for index, slot in enumerate(slots_of(codes, args.repeats), start=1):
        code = slot.split("|")[0]
        events = read_ledger(args.ledger)
        if any(e["slot"] == slot and e["event"] == "final" for e in events):
            continue
        repo = sandboxes[code]
        title, description = trial_task(texts, code, slot, getattr(args, "marker_prefix", "dbm"))
        task_id = ensure_task(platform, args.ledger, slot, repo, title, description, args.tags, args.changes[repo], getattr(args, "marker_prefix", "dbm"))
        done = await_chain(platform, args.ledger, slot, repo, task_id, clock() + args.trial_deadline, args.poll, clock, sleep, args.grace)
        final = {"slot": slot, "event": "final", "task_id": task_id, "terminal": done, "verdict": None}
        if done:
            history, main, _ = platform.attempts(repo, task_id)
            sha, branch = result_of(main[-1]) if main else (None, None)
            if main[-1]["status"] == "completed" and sha:
                final["verdict"] = evaluate({"run_id": main[-1]["id"], "task": code, "result_sha": sha})
        append(args.ledger, final)
        spent = sum(credit_of(platform, sandboxes[e["slot"].split("|")[0]], e["task_id"]) for e in read_ledger(args.ledger) if e["event"] == "final")
        finals = sum(1 for e in read_ledger(args.ledger) if e["event"] == "final")
        if finals == FIRST_TRIALS and spent > FIRST_TRIALS_CREDIT_LIMIT:
            print(f"stopped: the first {FIRST_TRIALS} trials spent {spent} credit, above {FIRST_TRIALS_CREDIT_LIMIT}", file=sys.stderr)
            return EXIT_STOPPED
        if spent > RUN_CREDIT_LIMIT:
            print(f"stopped: the run spent {spent} credit, above {RUN_CREDIT_LIMIT}", file=sys.stderr)
            return EXIT_STOPPED
    return EXIT_OK


def report(platform, ledger, set_doc, sandboxes, pinned):
    """The numbers of the run, read from the platform by the task ids the ledger holds, never from the ledger's own verdicts about outcomes."""
    events = read_ledger(ledger)
    digests = {e["run"]: e["digest"] for e in events if e["event"] == "digest"}
    trials = []
    for final in (e for e in events if e["event"] == "final"):
        code = final["slot"].split("|")[0]
        read = chain.read_chain(platform.get, sandboxes[code], final["task_id"])
        verdict = final.get("verdict") or {}
        trials.append({"code": code, "task_id": final["task_id"], "read": read, "evaluator_passed": True if verdict.get("verdict") == "success" else (False if verdict.get("verdict") == "fail" else None)})
    return config.report(set_doc, pinned, trials, lambda run_id: digests.get(run_id))


def evaluator(worktree, out_dir):
    """The evaluator of context-ab-eval 3.2 (`evaluate.sh`), run on a manifest it is handed; its verdict file is read back."""
    def evaluate(manifest):
        out = Path(out_dir)
        out.mkdir(parents=True, exist_ok=True)
        path = out / f"{manifest['run_id']}.manifest.json"
        path.write_text(json.dumps(manifest))
        subprocess.run(["bash", str(Path(__file__).parent / "evaluate.sh"), str(path)], env={**os.environ, "W": worktree, "OUT": str(out)}, capture_output=True)
        verdict = out / f"{manifest['run_id']}.verdict.json"
        return json.loads(verdict.read_text()) if verdict.exists() else {"verdict": "error", "reason": "the evaluator wrote no verdict"}
    return evaluate


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["run", "report"])
    for flag in ("set", "texts", "sandboxes", "ledger", "config"):
        parser.add_argument(f"--{flag}", required=True)
    parser.add_argument("--config-input", help="the configuration to pin (run only)")
    parser.add_argument("--base-url", required=True)
    parser.add_argument("--insecure", action="store_true")
    parser.add_argument("--tasks", type=lambda s: s.split(","))
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--tags", type=lambda s: s.split(","), default=["coding"])
    parser.add_argument("--trial-deadline", type=float, default=5400.0)
    parser.add_argument("--poll", type=float, default=30.0)
    parser.add_argument("--grace", type=float, default=180.0, help="seconds a settled chain must stay settled before the trial is final")
    parser.add_argument("--marker-prefix", default="dbm", help="marker prefix; a paired A/B run of one slot over two arms needs two distinct tasks")
    parser.add_argument("--worktree", help="a spare worktree for evaluate.sh (run only)")
    parser.add_argument("--evaluation-out")
    args = parser.parse_args(argv)
    token = os.environ.get("EGP_TOKEN")
    if not token:
        print("set EGP_TOKEN in the environment", file=sys.stderr)
        return EXIT_BAD_INPUT
    platform = Platform(args.base_url, token, args.insecure)
    set_doc = json.loads(Path(args.set).read_text())
    sandboxes_doc = json.loads(Path(args.sandboxes).read_text())
    sandboxes, args.changes = sandboxes_doc["sandboxes"], sandboxes_doc.get("changes", {})
    if args.command == "report":
        print(json.dumps(report(platform, args.ledger, set_doc, sandboxes, json.loads(Path(args.config).read_text())), ensure_ascii=False, indent=1))
        return EXIT_OK
    texts = json.loads(Path(args.texts).read_text())
    return run(args, platform, texts, set_doc, sandboxes, evaluator(args.worktree, args.evaluation_out))


if __name__ == "__main__":
    sys.exit(main())
