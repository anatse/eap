#!/usr/bin/env python3
"""P0.2a Measurement Setup — environment manifest generator.

Emits a reproducible environment manifest for every measurement series, per
openspec §8.2 (reproducibility). Intended to be run at the start of each
pilot/baseline wave and committed alongside raw measurements.

Fields cover: date/time, EAP commit SHA, benchmark fixture SHA, image digests,
toolchain versions, Kubernetes parameters, runtime class, CPU/memory limits,
node characteristics, container runtime, network/storage config, cache state,
model deployment, available model version, agent profile, prompts, tool schemas,
skillsets, budgets, retry policy, instrumentation used, acceptance contract.

Values that are unknown at P0.2a (no stand access, no registered model
deployments, empty model catalog) are recorded as "unknown" rather than
invented, per the owner decision (no made-up prices or metrics).
"""

import argparse
import json
import os
import platform
import subprocess
import sys
from datetime import datetime, timezone


def sh(cmd):
    try:
        out = subprocess.run(cmd, shell=True, capture_output=True, text=True, timeout=20)
        return out.stdout.strip() if out.returncode == 0 else None
    except Exception:
        return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--fixture-sha", default="unknown")
    ap.add_argument("--acceptance-contract", default="unknown")
    args = ap.parse_args()

    now = datetime.now(timezone.utc).isoformat()
    eap_sha = sh("git rev-parse HEAD") or "unknown"
    eap_branch = sh("git rev-parse --abbrev-ref HEAD") or "unknown"

    manifest = {
        "generated_at": now,
        "measurement_phase": "P0.2a Measurement Setup (first wave)",
        "eap": {
            "commit_sha": eap_sha,
            "branch": eap_branch,
            "repository": "enterprise-git-platform",
            "base_sha_audit": "7610c7238",
        },
        "benchmark_fixture": {
            "sha": args.fixture_sha,
            "note": "D1/D2/D3 fixtures pinned in design.md §8",
        },
        "host": {
            "os": platform.platform(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        },
        "toolchain": {
            "rustc": sh("rustc --version"),
            "cargo": sh("cargo --version"),
            "node": sh("node --version"),
            "npm": sh("npm --version"),
        },
        "kubernetes": {
            "available": "unknown (no stand access verified yet)",
            "events": "unknown",
            "pod_lifecycle": "unknown",
            "cpu_memory_metrics": "unknown",
            "requests_limits": "unknown",
            "cfs_throttling": "unknown",
            "container_runtime": "unknown",
            "runtime_class": "unknown",
            "node_characteristics": "unknown",
        },
        "storage_network": {
            "storage_metrics": "unknown",
            "network_metrics": "unknown",
            "registry_throughput": "unknown",
        },
        "caches": {
            "image_cache": "unknown",
            "git_object_cache": "unknown",
            "dependency_cache": "unknown",
            "build_cache": "unknown",
            "filesystem_cache": "unknown",
        },
        "model": {
            "deployment": "unknown (model catalog empty at this repo)",
            "available_version": "unknown",
            "temperature": "unknown",
            "seed": "unknown",
            "sampling_parameters": "unknown",
        },
        "agent": {
            "profile": "unknown",
            "skillsets": "unknown",
            "budgets": "unknown",
            "retry_policy": "unknown",
        },
        "instrumentation": {
            "used": ["list_agent_runs (MCP)", "get_agent_run_journal (MCP)", "list_checkpoints (MCP)"],
            "notes": "Production instrumentation I1-I4 HOLD (owner decision). No new large monitoring subsystem.",
        },
        "acceptance_contract": args.acceptance_contract,
        "cache_state_matrix": ["ABSENT", "PRESENT_UNPACKED"],
    }

    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(manifest, f, ensure_ascii=False, indent=2)
    print(json.dumps({"manifest": args.out, "eap_sha": eap_sha, "branch": eap_branch}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
