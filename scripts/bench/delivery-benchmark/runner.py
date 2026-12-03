#!/usr/bin/env python3
"""A/B runner of context-ab-eval (task 3.1; REQ-CAB-001, REQ-CAB-004; CAB-D3, CAB-Q4, CAB-Q5).

Moved unchanged in behaviour to scripts/bench/delivery-benchmark/ by delivery-benchmark task 1.1 (DBM-D7); the copy in
openspec/changes/context-ab-eval/evidence/3.1-runner.py stays as the record of that closed change and is not edited.

For every task of the frozen sample (3.1-sample.json) and every arm (3.1-arms.json) the runner creates one task per
repeat in the sandbox repository of that task and waits for its run. One slot is (task, arm, repeat).

Properties the task 3.1 proof rests on:
  * Both arms are created by the SAME code path (`task_payload`); the arm is not in the title, the description or the
    tags the model can read. Before anything is created the tool lists of the two arm profiles are compared and a
    difference stops the run with exit 2 (a different tool list changes the cache key and the credit, CAB-D4).
  * The ledger (JSON lines, append only) is the only state. A slot with a final event (`finished`, `dropped`) is never
    run again; a slot with a `task` event but no final one is resumed on the SAME task. A crash between the platform
    creating a task and the ledger recording it is repaired by looking the task up by its marker, never by creating a
    second one.
  * A run ended by the model limit is `paused` (exit 3); on resume the slot gets one more attempt. Any other ending that
    is not a success is `dropped` with its reason. The report lists dropped runs and never averages them.

Backends: `stub` (in memory, a state file, scripted outcomes; used by the dry run and the tests) and `platform` (the
REST API; see PlatformBackend for what it does not do yet).
"""
import argparse
import hashlib
import json
import os
import statistics
import sys
import urllib.request
import base64
from pathlib import Path

EXIT_OK, EXIT_BAD_INPUT, EXIT_GUARD, EXIT_PAUSED = 0, 1, 2, 3
MAX_ATTEMPTS = 2
FINAL = ("finished", "dropped")


class Crash(BaseException):
    """A scripted process death (stub backend only); BaseException so that no handler of the runner swallows it."""


# ---------------------------------------------------------------- backends

class StubBackend:
    """In-memory platform with a state file, so that a second invocation sees what the first one did."""

    def __init__(self, state_path, script=None, crash_after_create=None):
        self.path = Path(state_path)
        self.script = script or {}
        self.crash_after_create = crash_after_create
        self.creates_this_process = 0
        self.state = json.loads(self.path.read_text()) if self.path.exists() else {"tasks": {}, "creates": {}}

    def _save(self):
        self.path.write_text(json.dumps(self.state, sort_keys=True))

    def profile_tools(self, profile_id, version):
        return list(self.script.get("tools", {}).get(profile_id, ["read_file", "write_file", "run_command"]))

    def task_text(self, prefix):
        return (f"Task {prefix}", f"Do the work of task {prefix}.")

    def find_task(self, repo, marker):
        found = self.state["tasks"].get(f"{repo}|{marker}")
        return found["id"] if found else None

    def create_task(self, repo, marker, title, description, tags):
        key = f"{repo}|{marker}"
        self.state["creates"][key] = self.state["creates"].get(key, 0) + 1
        task_id = f"t-{len(self.state['tasks']) + 1:04d}"
        self.state["tasks"][key] = {"id": task_id, "repo": repo, "title": title, "description": description, "tags": tags}
        self._save()
        self.creates_this_process += 1
        if self.crash_after_create is not None and self.creates_this_process >= self.crash_after_create:
            raise Crash("scripted death after the platform created a task and before the ledger recorded it")
        return task_id

    def run_of_task(self, repo, task_id, slot, attempt):
        outcome = self.script.get("outcomes", {}).get(f"{slot}|{attempt}", "completed")
        digest = int(hashlib.sha1(f"{slot}|{attempt}".encode()).hexdigest()[:6], 16)
        credit = round(1.0 + (digest % 100) / 1000, 4)  # synthetic and the same for both arms: a stub says nothing about credit
        return {"run_id": f"r-{task_id}-{attempt}", "status": "terminal", "outcome": outcome,
                "result_sha": hashlib.sha1(f"{slot}|{attempt}|result".encode()).hexdigest() if outcome == "completed" else None,
                "credit": credit if outcome in ("completed", "failed", "model_limit") else None}


class PlatformBackend:
    """REST backend. Task creation and lookup follow the REST contract of the platform (`POST /repos/{id}/tasks` with
    title, description, skill_tags; `GET /repos/{id}/tasks`). NOT done here, left to 4.1 because it needs the live stand
    to be checked: reading the profile tool list, the run of a task with its result commit, and the credit of a run
    (the sum of `cost.provider_reported.amount` of its model-request receipts in the journal). Those calls raise, so a
    live run cannot silently proceed on guesses."""

    def __init__(self, base_url, token):
        self.base = base_url.rstrip("/")
        self.auth = "Basic " + base64.b64encode(f"git:{token}".encode()).decode()

    def _call(self, method, path, body=None):
        request = urllib.request.Request(self.base + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                         headers={"Authorization": self.auth, "Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=60) as response:
            return json.loads(response.read() or b"null")

    def profile_tools(self, profile_id, version):
        raise NotImplementedError("reading a profile tool list is verified on the stand in task 4.1")

    def task_text(self, prefix):
        raise NotImplementedError("resolving the original task by id prefix is verified on the stand in task 4.1")

    def find_task(self, repo, marker):
        for task in self._call("GET", f"/repos/{repo}/tasks"):
            if marker in task.get("title", ""):
                return task["id"]
        return None

    def create_task(self, repo, marker, title, description, tags):
        return self._call("POST", f"/repos/{repo}/tasks", {"title": title, "description": description, "skill_tags": tags})["id"]

    def run_of_task(self, repo, task_id, slot, attempt):
        raise NotImplementedError("reading the run, result commit and credit is verified on the stand in task 4.1")


# ---------------------------------------------------------------- ledger

def read_ledger(path):
    events = []
    if Path(path).exists():
        for line in Path(path).read_text().splitlines():
            if line.strip():
                events.append(json.loads(line))
    return events


def append(path, event):
    with open(path, "a") as handle:
        handle.write(json.dumps(event, sort_keys=True) + "\n")
        handle.flush()
        os.fsync(handle.fileno())


def slot_state(events, slot):
    """(last event of the slot or None, attempt number of it)."""
    mine = [e for e in events if e["slot"] == slot]
    return (mine[-1], mine[-1]["attempt"]) if mine else (None, 0)


# ---------------------------------------------------------------- runner

def marker_of(slot, attempt):
    """Opaque, identical in form for both arms: the arm must not be readable by the model."""
    return "[ab-" + hashlib.sha1(f"{slot}|{attempt}".encode()).hexdigest()[:8] + "]"


def task_payload(backend, task, arm_config, slot, attempt):
    """The ONE place a task is built; the arm enters only through the routing tags."""
    title, description = backend.task_text(task["task_prefix"])
    marker = marker_of(slot, attempt)
    return marker, f"{marker} {title}", description, list(arm_config["skill_tags"])


def check_arms(backend, arms):
    tools = {name: sorted(backend.profile_tools(cfg["profile_id"], cfg["profile_version"])) for name, cfg in arms.items()}
    names = sorted(tools)
    if any(tools[n] != tools[names[0]] for n in names):
        raise SystemExit(f"arms run with different tool lists, nothing created: {json.dumps(tools, sort_keys=True)}")
    return hashlib.sha1(json.dumps(tools[names[0]]).encode()).hexdigest()[:12]


def slots_of(codes, arm_names, repeats):
    """Repeat outermost, arm order alternating by repeat, so that an interruption leaves paired data."""
    for rep in range(1, repeats + 1):
        for code in codes:
            for arm in (arm_names if rep % 2 else list(reversed(arm_names))):
                yield f"{code}|{arm}|{rep}"


def run(sample, arms_doc, ledger, out_dir, backend, codes=None, repeats=None):
    arms = arms_doc["arms"]
    for name, cfg in arms.items():
        if any(cfg.get(k) in (None, "") for k in ("profile_id", "profile_version", "skill_tags")):
            print(f"arm {name} is not configured in the arms file", file=sys.stderr)
            return EXIT_BAD_INPUT
    tasks = {t["code"]: t for t in sample["tasks"]}
    codes = codes or list(tasks)
    for code in codes:
        if code not in tasks or not tasks[code].get("sandbox_repo_id"):
            print(f"task {code} is unknown or has no sandbox_repo_id", file=sys.stderr)
            return EXIT_BAD_INPUT
    try:
        tools_digest = check_arms(backend, arms)
    except SystemExit as stop:
        print(stop, file=sys.stderr)
        return EXIT_GUARD
    Path(out_dir).mkdir(parents=True, exist_ok=True)
    for slot in slots_of(codes, sorted(arms), repeats or arms_doc.get("repeats", 3)):
        code, arm, rep = slot.split("|")
        task, repo = tasks[code], tasks[code]["sandbox_repo_id"]
        events = read_ledger(ledger)
        last, attempt = slot_state(events, slot)
        if last and last["event"] in FINAL:
            continue
        if last is None or last["event"] == "paused":
            attempt += 1
            if attempt > MAX_ATTEMPTS:
                append(ledger, {"slot": slot, "attempt": attempt - 1, "event": "dropped", "reason": "model limit on every attempt"})
                continue
            marker, title, description, tags = task_payload(backend, task, arms[arm], slot, attempt)
            task_id = backend.find_task(repo, marker)  # a task created by a process that died before the ledger write
            if task_id is None:
                task_id = backend.create_task(repo, marker, title, description, tags)
            append(ledger, {"slot": slot, "attempt": attempt, "event": "task", "task_id": task_id, "repo": repo, "tools": tools_digest})
        else:
            task_id = last["task_id"] if last["event"] == "task" else next(e["task_id"] for e in reversed(events) if e["slot"] == slot and e["event"] == "task")
        result = backend.run_of_task(repo, task_id, slot, attempt)
        if result["outcome"] == "completed":
            manifest = {"run_id": result["run_id"], "task": code, "result_sha": result["result_sha"]}
            (Path(out_dir) / f"{code}-{arm}-{rep}.manifest.json").write_text(json.dumps(manifest, sort_keys=True))
            append(ledger, {"slot": slot, "attempt": attempt, "event": "finished", "run_id": result["run_id"], "result_sha": result["result_sha"], "credit": result["credit"]})
        elif result["outcome"] == "model_limit":
            append(ledger, {"slot": slot, "attempt": attempt, "event": "paused", "run_id": result["run_id"], "reason": "model limit", "task_id": task_id})
            print(f"paused at {slot}: model limit; run the same command again to continue", file=sys.stderr)
            return EXIT_PAUSED
        else:
            append(ledger, {"slot": slot, "attempt": attempt, "event": "dropped", "run_id": result["run_id"], "reason": f"run ended with outcome {result['outcome']}"})
    return EXIT_OK


def report(sample, arms_doc, ledger):
    """Pairs per task, success-independent counts and credit of FINISHED runs only; dropped and paused listed apart."""
    events = read_ledger(ledger)
    arm_names = sorted(arms_doc["arms"])
    lines = ["| task | " + " | ".join(f"{a} reps (credit)" for a in arm_names) + " |", "|---|" + "---|" * len(arm_names)]
    finished = {a: [] for a in arm_names}
    dropped = []
    for task in sample["tasks"]:
        cells = []
        for arm in arm_names:
            cell = []
            for rep in range(1, arms_doc.get("repeats", 3) + 1):
                slot = f"{task['code']}|{arm}|{rep}"
                last, _ = slot_state(events, slot)
                if last and last["event"] == "finished":
                    cell.append(f"{last['credit']}")
                    finished[arm].append(last["credit"])
                elif last and last["event"] in ("dropped", "paused"):
                    cell.append("dropped" if last["event"] == "dropped" else "paused")
                    dropped.append((slot, last["event"], last.get("reason", "")))
                else:
                    cell.append("not run")
            cells.append(", ".join(cell))
        lines.append(f"| {task['code']} | " + " | ".join(cells) + " |")
    lines.append("")
    for arm in arm_names:
        values = finished[arm]
        lines.append(f"{arm}: finished {len(values)}, median credit of finished {round(statistics.median(values), 4) if values else 'n/a'}")
    lines.append("")
    lines.append("dropped or paused (not averaged): " + (", ".join(f"{s} [{e}: {r}]" for s, e, r in dropped) if dropped else "none"))
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    # No default: the sample and arms files of context-ab-eval did not move with the tool.
    parser.add_argument("--sample", required=True)
    parser.add_argument("--arms", required=True)
    parser.add_argument("--ledger", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--backend", choices=["stub", "platform"], default="platform")
    parser.add_argument("--stub-state")
    parser.add_argument("--stub-script", help="JSON: outcomes {slot|attempt: outcome}, tools {profile: [tool]}")
    parser.add_argument("--stub-crash-after-create", type=int)
    parser.add_argument("--tasks", help="comma separated task codes (default: all of the sample)")
    parser.add_argument("--repeats", type=int)
    parser.add_argument("--report", action="store_true", help="print the report and exit")
    args = parser.parse_args(argv)
    sample, arms_doc = json.loads(Path(args.sample).read_text()), json.loads(Path(args.arms).read_text())
    if args.report:
        print(report(sample, arms_doc, args.ledger))
        return EXIT_OK
    if args.backend == "stub":
        script = json.loads(Path(args.stub_script).read_text()) if args.stub_script else None
        backend = StubBackend(args.stub_state, script, args.stub_crash_after_create)
    else:
        backend = PlatformBackend(os.environ["EGP_URL"], os.environ["EGP_TOKEN"])
    return run(sample, arms_doc, args.ledger, args.out, backend, args.tasks.split(",") if args.tasks else None, args.repeats)


if __name__ == "__main__":
    sys.exit(main())
