#!/usr/bin/env python3
"""Build scripts/bench/delivery-benchmark/sets/v1.json from records, not from memory (delivery-benchmark 1.2).

Inputs, all in the repository: context-ab-eval/evidence/3.1-sample.json (codes, classes, short commits),
scripts/bench/delivery-benchmark/evaluate.sh (merge, crate, test files and red tests per task),
1.2-platform-records.json (runs and MRs of the platform), sets/v1.task-texts.json (task texts of the platform).
Run from the repository root:  python3 -I openspec/changes/delivery-benchmark/evidence/1.2-build-set.py
Each name token is first checked to occur in the added lines of the reference merge, so it is a name the tests need.
"""
import json
import re
import subprocess
import sys
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[4]
TOOL = ROOT / "scripts/bench/delivery-benchmark"
sys.path.insert(0, str(TOOL))
import setfile  # noqa: E402

# what the red tests need to be named; the first column of the check is the diff of the merge, the second the task text
NAME_TOKENS = {
    "mar31": ["revision"],
    "mro12": ["get_change_set"],
    "mar41": ["adoption-preview"],
    "mar71": ["McpConnection"],
    "peb15": ["architecture_conformance_trigger::handle"],
    "mar69": ["provider_usage_receipt"],
}


def git(*args):
    return subprocess.run(["git", "-C", str(ROOT), *args], check=True, capture_output=True, text=True).stdout.strip()


def eval_rows():
    """The task_row lines of evaluate.sh: code -> (merge, crate, test files, tests)."""
    rows = {}
    for line in (TOOL / "evaluate.sh").read_text().splitlines():
        match = re.match(r'\s+(\w+)\) echo "([0-9a-f]{40})\|([^|]+)\|([^|]+)\|([^"]+)" ;;', line)
        if match:
            code, merge, crate, files, tests = match.groups()
            tests_dir = "apps/server/src/tests"
            rows[code] = (merge, crate, [f.replace("$S", tests_dir) for f in files.split()], tests.split())
    return rows


def main():
    sample = json.loads((ROOT / "openspec/changes/context-ab-eval/evidence/3.1-sample.json").read_text())["tasks"]
    records = json.loads((ROOT / "openspec/changes/delivery-benchmark/evidence/1.2-platform-records.json").read_text())["tasks"]
    texts = json.loads((TOOL / "sets/v1.task-texts.json").read_text())
    rows = eval_rows()
    tasks = []
    for entry in sample:
        code = entry["code"]
        merge, crate, files, tests = rows[code]
        base = git("rev-parse", merge + "^1")
        assert base.startswith(entry["base"]) and merge.startswith(entry["merge"]), f"{code}: sample and evaluate.sh disagree"
        tokens = NAME_TOKENS.get(code, [])
        for token in tokens:
            added = git("diff", base, merge, "--", *files)
            assert token in added, f"{code}: token {token!r} is not in the test files the merge added"
        description = texts["tasks"][code]["description"]
        record = records[code]
        tasks.append({
            "code": code, "task_id": texts["tasks"][code]["task_id"], "mr_id": record["mr_id"], "merge": merge, "base": base,
            "crate": crate, "test_files": files, "tests": tests, "class": {"behaviour": "behaviour", "new-name": "new-name"}[entry["class"]],
            "name_tokens": tokens, "name_in_text": setfile.name_in_text(description, tokens) if entry["class"] == "new-name" else None,
            "task_text_sha256": texts["tasks"][code]["description_sha256"],
            "reference_runs": [dict(run, human_involved=None) for run in record["runs"]],
            "reference_branch": record["mr_branch"],
        })
    doc = {
        "version": "v1", "frozen": False,
        "note": "Eight tasks of context-ab-eval 1.1 (DBM-D1). human_involved null: the platform history shows no action of a human, "
                "but the runs are sessions of a person's harness, so it cannot be said they ran without one. frozen turns true with the first run (task 4.1).",
        "weak_models": ["deepseek-v4-flash"],
        "dropped": [],
        "tasks": tasks,
    }
    setfile.validate(doc)
    setfile.check_name_flags(doc, texts)
    (TOOL / "sets/v1.json").write_text(json.dumps(doc, ensure_ascii=False, indent=1) + "\n")
    print("written", len(tasks), "tasks")


main()
