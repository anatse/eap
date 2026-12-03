#!/usr/bin/env python3
"""Pinned configuration of a benchmark run, mixed runs and the comparison report (delivery-benchmark 2.3; REQ-DBM-002, REQ-DBM-006; DBM-D6).

A run pins its configuration BEFORE the first slot (`pin`): the version of the set, the deployment id and version, the profile id and
version, the version of the `process-definition`, the digest of the worker image, the hash of the tool list, the hash of the `.platform/`
snapshot and the commit of this tool. The pin is written once; pinning a different configuration over it is refused, so a run cannot be
re-described after the fact.

What each trial really ran with is read from the PLATFORM, not from the settings that were meant to apply:
  * profile id and version: the runs of the trial (`chain.read_chain`);
  * deployment id and version: the `dispatched` events of the task history;
  * the worker image digest: `image_digest_of(run_id)`, the digest of the image the run's own container started from. It is never read from
    the profile setting: a profile may name an image that is no longer the one that ran, and a swap would then be invisible. `None` (the
    container is gone) means unverified, not equal.
A trial whose observed value differs from the pin makes the run MIXED (REQ-DBM-002): the report still shows its numbers and `compare` refuses it.
A value the platform does not expose per run cannot be observed; it is listed in `unverified` and never claimed to match. Fields that no
source gives per run today: the set version, the process-definition version, the tool-list hash, the snapshot hash and the tool commit.

`compare` (REQ-DBM-006) refuses runs of different set versions (naming both) and mixed runs (naming each finding). Otherwise it shows both
numbers of each run, overall and per group, their difference, and names the pinned fields in which the two configurations differ.
"""
import json
import subprocess
import sys
from pathlib import Path

import metric

FIELDS = ("set_version", "deployment_id", "deployment_version", "profile_id", "profile_version", "process_definition_version",
          "worker_image_digest", "tool_list_hash", "platform_snapshot_digest", "tool_commit")
NOT_OBSERVABLE_PER_RUN = ("set_version", "process_definition_version", "tool_list_hash", "platform_snapshot_digest", "tool_commit")
GROUPS = ("поведение", "имя названо", "имя не названо")


class ConfigError(ValueError):
    pass


def pin(path, config):
    """Write the configuration once, before the first slot. Pinning the same configuration again is a no-op; another one is refused."""
    missing = [field for field in FIELDS if config.get(field) in (None, "")]
    if missing:
        raise ConfigError(f"the configuration is not complete, missing: {', '.join(missing)}")
    config = {field: config[field] for field in FIELDS}
    path = Path(path)
    if path.exists():
        existing = json.loads(path.read_text())
        if existing != config:
            changed = [field for field in FIELDS if existing.get(field) != config[field]]
            raise ConfigError(f"the run is already pinned with another configuration, differing in: {', '.join(changed)}")
        return existing
    path.write_text(json.dumps(config, indent=1, sort_keys=True) + "\n")
    return config


def kubectl_output(run_id, namespace="platform-dev"):
    """The `imageID` of the container of the pod labelled with the managed run, as kubectl prints it (empty: no such pod)."""
    return subprocess.run(
        ["kubectl", "-n", namespace, "get", "pods", "-l", f"platform.example/managed-run={run_id}", "-o",
         "jsonpath={range .items[*]}{.status.containerStatuses[*].imageID}{\"\\n\"}{end}"],
        check=True, capture_output=True, text=True).stdout


def pod_image_digest(run_id, kubectl=kubectl_output):
    """The digest of the image the run's own container started from, or None when the pod is gone (then it is unverified, not equal).
    Two different images for one run are a finding by themselves: they are returned joined, which never equals a pin."""
    images = sorted({line.strip() for line in kubectl(run_id).splitlines() if line.strip()})
    return " ".join(images) if images else None


def observed_values(read, image_digest_of):
    """`[(run id or None, field, value or None)]` for one trial, read from the platform."""
    seen = []
    for run in (read.get("chain") or []) + (read.get("extra_runs") or []):
        seen.append((run["id"], "profile_id", run.get("profile_id")))
        seen.append((run["id"], "profile_version", run.get("profile_version")))
        seen.append((run["id"], "worker_image_digest", image_digest_of(run["id"])))
    for event in read.get("history") or []:
        if event.get("kind") == "dispatched":
            seen.append((None, "deployment_id", (event.get("data") or {}).get("deployment_id")))
            seen.append((None, "deployment_version", (event.get("data") or {}).get("deployment_version")))
    return seen


def mixed_findings(pinned, trials, image_digest_of):
    """`{mixed, findings, unverified}`: what differs from the pin, and what could not be checked against it."""
    findings, unverified = [], set(NOT_OBSERVABLE_PER_RUN)
    for trial in trials:
        for run_id, field, value in observed_values(trial["read"], image_digest_of):
            if value is None:
                unverified.add(field)
            elif value != pinned[field]:
                findings.append({"code": trial["code"], "run": run_id, "field": field, "pinned": pinned[field], "seen": value})
    return {"mixed": bool(findings), "findings": findings, "unverified": sorted(unverified)}


def group_of(task):
    if task["class"] == "behaviour":
        return "поведение"
    return "имя названо" if task["name_in_text"] else "имя не названо"


def report(set_doc, pinned, trials, image_digest_of):
    """One run: its two numbers overall and per group, and whether it is mixed. `trials`: `{"code", "task_id", "read", "evaluator_passed"}`."""
    groups = {task["code"]: group_of(task) for task in set_doc["tasks"]}
    unknown = [trial["code"] for trial in trials if trial["code"] not in groups]
    if unknown:
        raise ConfigError(f"trials of tasks that are not in set {set_doc['version']}: {', '.join(unknown)}")
    per_group = {name: metric.score([trial for trial in trials if groups[trial["code"]] == name]) for name in GROUPS}
    return {"set_version": set_doc["version"], "config": pinned, "overall": metric.score(trials), "groups": per_group,
            **mixed_findings(pinned, trials, image_digest_of)}


def share(score):
    return score["accepted"] / score["trials"] if score["trials"] else None


def delta(first, second):
    """Difference of the two numbers of one scope: the share in points, the cost of an accepted result (None if either has none)."""
    a, b = share(first), share(second)
    cost_a, cost_b = first["cost_per_accepted"], second["cost_per_accepted"]
    return {"share_points": None if a is None or b is None else round((b - a) * 100, 1),
            "cost_per_accepted": None if cost_a is None or cost_b is None else round(cost_b - cost_a, 6),
            "cost_is_lower_bound": first["cost_is_lower_bound"] or second["cost_is_lower_bound"]}


def compare(first, second):
    """The comparison of two runs, or a refusal that names why. Refusals are `ConfigError`."""
    if first["set_version"] != second["set_version"]:
        raise ConfigError(f"runs of different set versions are not compared: {first['set_version']} and {second['set_version']}")
    for name, run in (("first", first), ("second", second)):
        if run["mixed"]:
            named = "; ".join(f"{f['code']} run {f['run']}: {f['field']} pinned {f['pinned']}, seen {f['seen']}" for f in run["findings"])
            raise ConfigError(f"the {name} run is mixed and is not compared: {named}")
    differing = [field for field in FIELDS if first["config"][field] != second["config"][field]]
    return {"set_version": first["set_version"], "config_differences": differing,
            "first": {"overall": first["overall"], "groups": first["groups"]}, "second": {"overall": second["overall"], "groups": second["groups"]},
            "difference": {"overall": delta(first["overall"], second["overall"]),
                           "groups": {name: delta(first["groups"][name], second["groups"][name]) for name in GROUPS}}}


if __name__ == "__main__":
    sys.exit("config.py is a library: the run command (2.x) pins and reports through it")
