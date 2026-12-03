#!/usr/bin/env python3
"""Versions of the delivery benchmark set (delivery-benchmark task 1.2; REQ-DBM-001; DBM-D1).

A set file lists, for every task: the platform task id, the reference merge request and the merge commit, the base
commit, the tests that are red on the base, the class, and whether the task text names the interface the tests need.
Rules checked when a set is loaded:
  * a task whose reference result came from a weak model without a human is refused (the candidate is not in the set);
  * the name flag is `true`/`false` for class `new-name` and `null` only for class `behaviour`;
  * two sets of different versions are never compared.
No dependencies outside the standard library (DBM-D7).
"""
import json
import re
import sys
from pathlib import Path

CLASSES = ("behaviour", "new-name")
HEX40 = re.compile(r"^[0-9a-f]{40}$")
UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
REQUIRED = ("code", "task_id", "mr_id", "merge", "base", "crate", "test_files", "tests", "class", "name_in_text", "name_tokens", "reference_runs")


class SetError(ValueError):
    """A set file that must not be used; the message names the task or the versions."""


def name_in_text(text, tokens):
    """True when one of `tokens` stands in `text` as a whole word. The flag of v1.json is this function applied to the
    task text the platform holds, never a value typed from memory."""
    return any(re.search(r"(?<![\w])" + re.escape(token) + r"(?![\w])", text) for token in tokens)


def weak_accepted_runs(task, weak_models):
    """Reference runs of a task that make it ineligible: a weak model, and a human not shown to have been involved.
    A run whose human involvement is unknown (`null`) counts as without a human: the safe side for exclusion."""
    return [run for run in task["reference_runs"] if run["model_id"] in weak_models and run.get("human_involved") is not True]


def validate(doc):
    for key in ("version", "weak_models", "tasks"):
        if key not in doc:
            raise SetError(f"the set has no {key!r}")
    if not re.fullmatch(r"v[0-9]+", str(doc["version"])):
        raise SetError(f"version {doc['version']!r} is not v<number>")
    if not doc["weak_models"]:
        raise SetError("weak_models is empty: a check against it would pass everything")
    codes = set()
    for task in doc["tasks"]:
        where = task.get("code", "<no code>")
        missing = [key for key in REQUIRED if key not in task]
        if missing:
            raise SetError(f"task {where} lacks {missing}")
        if task["code"] in codes:
            raise SetError(f"task {where} is listed twice")
        codes.add(task["code"])
        if task["class"] not in CLASSES:
            raise SetError(f"task {where}: class {task['class']!r} is not one of {CLASSES}")
        if not UUID.match(task["task_id"]) or not UUID.match(task["mr_id"]):
            raise SetError(f"task {where}: task_id and mr_id must be full ids")
        if not HEX40.match(task["merge"]) or not HEX40.match(task["base"]):
            raise SetError(f"task {where}: merge and base must be full commit ids")
        if not task["tests"]:
            raise SetError(f"task {where} names no test that is red on the base")
        flag = task["name_in_text"]
        if task["class"] == "new-name" and not isinstance(flag, bool):
            raise SetError(f"task {where}: a new-name task needs name_in_text true or false")
        if task["class"] == "behaviour" and flag is not None:
            raise SetError(f"task {where}: a behaviour task needs no new name, name_in_text must be null")
        if task["class"] == "new-name" and not task["name_tokens"]:
            raise SetError(f"task {where}: name_tokens is empty, name_in_text cannot be checked")
        weak = weak_accepted_runs(task, doc["weak_models"])
        if weak:
            raise SetError(f"task {where} has a reference result of a weak model without a human: "
                           f"run {weak[0]['run_id']} ({weak[0]['model_id']}); it is not eligible for the set")
    return doc


def load_set(path):
    return validate(json.loads(Path(path).read_text()))


def check_name_flags(doc, task_texts):
    """Recompute name_in_text of every task from the platform task texts; a flag that differs is an error."""
    for task in doc["tasks"]:
        if task["class"] != "new-name":
            continue
        text = task_texts["tasks"][task["code"]]["description"]
        actual = name_in_text(text, task["name_tokens"])
        if actual != task["name_in_text"]:
            raise SetError(f"task {task['code']}: name_in_text is {task['name_in_text']} but the task text gives {actual}")


def compare_sets(first, second):
    """Numbers of runs of two set versions are not comparable (REQ-DBM-001)."""
    if first["version"] != second["version"]:
        raise SetError(f"sets of different versions are not compared: {first['version']} and {second['version']}")
    return True


def group_of(task):
    """The three groups of the report (REQ-DBM-006): behaviour, name named, name not named."""
    if task["class"] == "behaviour":
        return "behaviour"
    return "name named" if task["name_in_text"] else "name not named"


if __name__ == "__main__":
    loaded = load_set(sys.argv[1])
    counts = {}
    for item in loaded["tasks"]:
        counts[group_of(item)] = counts.get(group_of(item), 0) + 1
    print(f"{loaded['version']}: {len(loaded['tasks'])} tasks, groups {counts}")
