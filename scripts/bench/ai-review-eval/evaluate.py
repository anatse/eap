#!/usr/bin/env python3
"""Score saved AI review results against the versioned fixture set."""

import argparse
import hashlib
import json
import sys
from pathlib import Path


def fingerprint(finding):
    title = " ".join(finding["title"].split()).translate(
        str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "abcdefghijklmnopqrstuvwxyz")
    ).rstrip(".!?")
    canonical = f'{finding["file"]}\0{finding["category"]}\0{title}'
    return hashlib.sha256(canonical.encode()).hexdigest()


def cost_from_usage_receipts(run):
    receipts = run.get("usage_receipts")
    if receipts is None:
        return run.get("cost_micros")
    if not receipts or any(receipt.get("is_unknown") for receipt in receipts):
        return None
    amounts = [
        receipt.get("provider_usage", {}).get("cost", {}).get("amount_micros")
        for receipt in receipts
    ]
    return sum(amounts) if all(isinstance(amount, int) and amount >= 0 for amount in amounts) else None


def evaluate(dataset, results):
    if "profiles" not in results and "cases" in results:
        profiles = {}
        for case in results["cases"]:
            role = f'{case["profile_role"]}:' if case.get("profile_role") else ""
            profile = f'{role}{case["profile_id"]}@{case["profile_version"]}'
            run = dict(case)
            result = run.pop("result", None) or {}
            run["outcome"] = result.get("outcome", run["status"])
            run["findings"] = result.get("findings", [])
            profiles.setdefault(profile, {"profile": profile, "runs": []})["runs"].append(run)
        results = {"profiles": list(profiles.values())}
    cases = {case["id"]: case for case in dataset["cases"]}
    reports = []
    for profile in results["profiles"]:
        seen = set()
        true_positives = false_positives = false_negatives = 0
        outcomes = {name: 0 for name in ("passed", "findings", "incomplete", "unavailable")}
        costs = []
        latencies = []
        complete = True
        for run in profile["runs"]:
            case_id = run["case_id"]
            if case_id not in cases or case_id in seen:
                raise ValueError(f"unknown or duplicate case {case_id!r} for {profile['profile']}")
            seen.add(case_id)
            outcome = run["outcome"]
            if outcome not in outcomes:
                raise ValueError(f"unknown outcome {outcome!r} for {case_id}")
            outcomes[outcome] += 1
            expected = {fingerprint(item) for item in cases[case_id]["expected_findings"]}
            predicted = {fingerprint(item) for item in run.get("findings", [])}
            dismissed = set(run.get("human_dismissed_fingerprints", []))
            true_positives += len((expected & predicted) - dismissed)
            false_positives += len((predicted - expected) | dismissed)
            false_negatives += len(expected - predicted - dismissed)
            if outcome in ("incomplete", "unavailable"):
                complete = False
            costs.append(cost_from_usage_receipts(run))
            latencies.append(run.get("latency_ms"))
        missing = set(cases) - seen
        if missing:
            complete = False
            for case_id in missing:
                false_negatives += len({fingerprint(item) for item in cases[case_id]["expected_findings"]})
        precision_denominator = true_positives + false_positives
        recall_denominator = true_positives + false_negatives
        reports.append({
            "profile": profile["profile"],
            "prompt_hash": profile.get("prompt_hash"),
            "complete": complete,
            "missing_cases": sorted(missing),
            "outcomes": outcomes,
            "true_positives": true_positives,
            "false_positives": false_positives,
            "false_negatives": false_negatives,
            "human_dismissals": sum(len(run.get("human_dismissed_fingerprints", [])) for run in profile["runs"]),
            "precision": true_positives / precision_denominator if precision_denominator else None,
            "recall": true_positives / recall_denominator if recall_denominator else None,
            "total_cost_micros": sum(costs) if costs and all(value is not None for value in costs) else None,
            "total_latency_ms": sum(latencies) if latencies and all(value is not None for value in latencies) else None,
        })
    return {"dataset_version": dataset["version"], "profiles": reports}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path, help="JSON with saved per-profile case results")
    parser.add_argument("--dataset", type=Path, default=Path(__file__).parent / "sets/v1.json")
    args = parser.parse_args()
    try:
        report = evaluate(json.loads(args.dataset.read_text()), json.loads(args.results.read_text()))
    except (OSError, json.JSONDecodeError, KeyError, TypeError, ValueError) as error:
        print(f"ai-review-eval: {error}", file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0 if all(profile["complete"] for profile in report["profiles"]) else 1


if __name__ == "__main__":
    raise SystemExit(main())
