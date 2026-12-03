#!/usr/bin/env python3
"""Reads one benchmark trial from the platform (delivery-benchmark 2.1; REQ-DBM-003, REQ-DBM-004, REQ-DBM-005; DBM-D3, DBM-D5).

A trial is a chain of runs of one task. This module reads, through REST only and by task id (never from the runner's
ledger): the task, the chain of runs by `parent_run_id`, the terminal state and result of the LAST attempt, the credit of
every run, and the task history. It decides nothing about acceptance (2.2); it hands the report what the platform says.

`get(path)` is any function that returns the parsed JSON of one GET: the live backend, or a recording of real answers.

Credit of a run: the sum of `usage.credit` over the `model_response` entries of its journal, read page by page until
`next_after_seq` is null. A run that started and has no credit on some model response, or whose journal is incomplete, has
unknown credit: its known part is still summed, and the report must call the total a lower bound. A run that never started
(`started_at` null) made no model request: its credit is 0 and known.

The chain of the trial is the one that holds the earliest run of the task. Any other run of the task (a second chain) is
reported apart in `extra_runs` and still counts toward the credit: the platform ran it, and the report must not lose it.
"""
import sys

TERMINAL = ("completed", "failed", "cancelled", "timed_out")


def pages(get, path, key):
    """All items of a paged answer (`next_after_seq` cursor)."""
    items, after = [], None
    while True:
        body = get(path if after is None else f"{path}?after_seq={after}")
        items.extend(body.get(key) or [])
        after = body.get("next_after_seq")
        if after is None:
            return items


def run_credit(get, repo, run):
    """`(credit, unknown, responses, with_credit)` of one run from its journal."""
    if run.get("started_at") is None:
        return 0.0, False, 0, 0
    entries = pages(get, f"/repos/{repo}/agent-runs/{run['id']}/journal", "entries")
    credits = [((entry.get("body") or {}).get("usage") or {}).get("credit") for entry in entries if entry.get("kind") == "model_response"]
    known = [value for value in credits if isinstance(value, (int, float))]
    unknown = run.get("journal_incomplete") is True or len(known) != len(credits) or not credits
    return round(sum(known), 6), unknown, len(credits), len(known)


def run_summary(get, repo, attempt):
    run = get(f"/repos/{repo}/agent-runs/{attempt['id']}")
    credit, unknown, responses, with_credit = run_credit(get, repo, run)
    # A policy evaluation with verdict `human_gate` means the run needed a human approval (DBM-D4).
    verdicts = [evaluation.get("verdict") for evaluation in get(f"/repos/{repo}/agent-runs/{attempt['id']}/policy-evaluations")]
    failure = attempt.get("failure") or {}
    return {
        "id": run["id"], "parent_run_id": run.get("parent_run_id"), "status": run["status"], "outcome": attempt.get("outcome"),
        "failure_class": failure.get("class"), "summary": attempt.get("summary"), "model_id": run.get("model_id"),
        "profile_id": run.get("profile_id"), "profile_version": run.get("profile_version"), "created_at": run.get("created_at"), "finished_at": run.get("finished_at"),
        "journal_incomplete": run.get("journal_incomplete") is True, "policy_verdicts": verdicts,
        "credit": credit, "credit_unknown": unknown, "model_responses": responses, "responses_with_credit": with_credit,
    }


def in_chain_order(chain):
    """The attempts of one chain, each after its parent."""
    by_parent = {attempt.get("parent_run_id"): attempt for attempt in chain}
    ordered, parent = [], None
    while parent in by_parent and len(ordered) < len(chain):
        attempt = by_parent[parent]
        ordered.append(attempt)
        parent = attempt["id"]
    if len(ordered) != len(chain):
        raise ValueError("the runs of a chain do not form one line by parent_run_id")
    return ordered


def read_chain(get, repo, task_id):
    task = get(f"/repos/{repo}/tasks/{task_id}")
    chains = [in_chain_order(chain) for chain in get(f"/repos/{repo}/tasks/{task_id}/attempts")["chains"]]
    history = pages(get, f"/repos/{repo}/tasks/{task_id}/history", "events")
    if not chains:
        return {"task": task, "chain": [], "extra_runs": [], "last_attempt": None, "terminal": False, "no_terminal_reason": "no run",
                "credit": {"known": 0.0, "unknown_runs": 0, "lower_bound": False}, "history": history}
    main = min(chains, key=lambda chain: chain[0]["created_at"])
    summaries = {id(chain): [run_summary(get, repo, attempt) for attempt in chain] for chain in chains}
    chain = summaries[id(main)]
    extra = [run for other in chains if other is not main for run in summaries[id(other)]]
    every = chain + extra
    last = chain[-1]
    terminal = last["status"] in TERMINAL
    return {
        "task": task, "chain": chain, "extra_runs": extra, "last_attempt": last, "terminal": terminal,
        "no_terminal_reason": None if terminal else f"the last attempt is {last['status']}",
        "credit": {"known": round(sum(run["credit"] for run in every), 6), "unknown_runs": sum(run["credit_unknown"] for run in every),
                   "lower_bound": any(run["credit_unknown"] for run in every)},
        "history": history,
    }


if __name__ == "__main__":
    sys.exit("chain.py is a library: see record_chain_fixture.py and the 4.1 report")
