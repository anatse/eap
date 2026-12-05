#!/usr/bin/env python3
"""P0.2a Measurement Setup — historical Agent Run collector.

Reads a raw MCP `list_agent_runs` dump (JSON) and produces:
  * per-status duration statistics (created_at -> started_at -> finished_at)
  * model / harness / gateway_mode distribution
  * token / cost / usage_source availability (self-reporting coverage)
  * completed / failed / cancelled run samples
  * acceptance check: every terminal run carries created_at and status

Usage:
    python3 scripts/bench/p02a_collect.py --input evidence/measurements/historical_runs_2026-12-05.json \
        --out evidence/measurements/historical_runs_stats_2026-12-05.json

This script performs no network/MCP calls itself: the raw dump is produced by
calling `list_agent_runs(repo_id, limit=...)` through the platform MCP surface
within an agent session and saving the result. The script is deterministic and
re-runnable against any dump produced the same way.
"""

import argparse
import json
import statistics
import sys
from datetime import datetime


def parse_ts(ts):
    if not ts:
        return None
    return datetime.fromisoformat(ts.replace("Z", "+00:00"))


def load(path):
    with open(path, "r", encoding="utf-8") as f:
        return json.load(f)


def stats_ms(values):
    if not values:
        return {"count": 0}
    return {
        "count": len(values),
        "min_ms": min(values),
        "max_ms": max(values),
        "median_ms": statistics.median(values),
        "mean_ms": statistics.mean(values),
    }


def collect(dump):
    runs = dump.get("runs", [])
    by_status = {}
    by_model = {}
    by_harness = {}
    by_gateway = {}
    durations = {}  # status -> [ms]
    with_tokens = 0
    with_cost = 0
    with_model = 0
    terminal = []
    acceptance_failures = []

    for r in runs:
        status = r.get("status") or "(null)"
        by_status[status] = by_status.get(status, 0) + 1
        by_model[r.get("model_id") or "(null)"] = by_model.get(r.get("model_id") or "(null)", 0) + 1
        by_harness[r.get("harness") or "(null)"] = by_harness.get(r.get("harness") or "(null)", 0) + 1
        by_gateway[r.get("gateway_mode") or "(null)"] = by_gateway.get(r.get("gateway_mode") or "(null)", 0) + 1
        if r.get("input_tokens") or r.get("output_tokens"):
            with_tokens += 1
        if r.get("reported_cost_micros") is not None:
            with_cost += 1
        if r.get("model_id"):
            with_model += 1
        if status in ("completed", "failed", "cancelled"):
            terminal.append(r)
        # acceptance: every run must have created_at and status
        if not r.get("created_at") or not r.get("status"):
            acceptance_failures.append(r.get("id"))
        # duration for terminal runs with both timestamps
        if status in ("completed", "failed", "cancelled") and r.get("created_at") and r.get("finished_at"):
            try:
                d = (parse_ts(r["finished_at"]) - parse_ts(r["created_at"])).total_seconds() * 1000
                durations.setdefault(status, []).append(d)
            except Exception:
                pass

    duration_stats = {s: stats_ms(v) for s, v in durations.items()}
    terminal_sample = sorted(terminal, key=lambda r: r.get("created_at") or "")[:10]

    return {
        "source_dump": dump.get("source"),
        "collected_at": dump.get("collected_at"),
        "repo_id": dump.get("repo_id"),
        "base_sha": dump.get("base_sha"),
        "run_count": len(runs),
        "by_status": by_status,
        "by_model": by_model,
        "by_harness": by_harness,
        "by_gateway_mode": by_gateway,
        "token_coverage": {"runs_with_tokens": with_tokens, "share": with_tokens / len(runs) if runs else 0},
        "cost_coverage": {"runs_with_cost": with_cost, "share": with_cost / len(runs) if runs else 0},
        "model_coverage": {"runs_with_model": with_model, "share": with_model / len(runs) if runs else 0},
        "duration_stats_seconds": {
            s: {k: (round(v / 1000, 3) if k != "count" else v) for k, v in st.items()}
            for s, st in duration_stats.items()
        },
        "terminal_sample": [
            {
                "id": r.get("id"),
                "status": r.get("status"),
                "model_id": r.get("model_id"),
                "harness": r.get("harness"),
                "duration_s": round(((parse_ts(r["finished_at"]) - parse_ts(r["created_at"])).total_seconds()), 3)
                if (r.get("created_at") and r.get("finished_at")) else None,
                "tokens_in": r.get("input_tokens"),
                "tokens_out": r.get("output_tokens"),
                "cost_micros": r.get("reported_cost_micros"),
                "outcome": r.get("outcome"),
            }
            for r in terminal_sample
        ],
        "acceptance": {
            "every_terminal_run_has_created_at_and_status": len(acceptance_failures) == 0,
            "failures": acceptance_failures,
        },
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--input", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    dump = load(args.input)
    result = collect(dump)
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
    if not result["acceptance"]["every_terminal_run_has_created_at_and_status"]:
        print("ACCEPTANCE FAILURE: runs missing created_at/status:", result["acceptance"]["failures"], file=sys.stderr)
        return 1
    print(json.dumps({
        "run_count": result["run_count"],
        "by_status": result["by_status"],
        "token_coverage_share": result["token_coverage"]["share"],
        "cost_coverage_share": result["cost_coverage"]["share"],
        "acceptance_passed": result["acceptance"]["every_terminal_run_has_created_at_and_status"],
    }, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
