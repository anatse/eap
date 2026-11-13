#!/usr/bin/env python3
"""The two numbers of the delivery benchmark (delivery-benchmark 2.2; REQ-DBM-003, REQ-DBM-004, REQ-DBM-005; DBM-D3, DBM-D4, DBM-D5).

Input: for every trial of a run, what `chain.read_chain` read from the platform (by task id) and the evaluator's verdict on the result
(`evaluator_passed`: reference tests green on the result, or None when the evaluator did not finish). The runner's own ledger is NOT an
input: a trial the runner calls a success is accepted only if the platform records say so (DBM-D5).

A trial is accepted only if ALL hold, checked in this order, and the first failing check is the reason the report names:
  1. the chain reached a terminal               else "нет терминала" (REQ-DBM-005; the trial stays in the denominator)
  2. the LAST attempt on the platform completed  else "последняя попытка <status>"
  3. the evaluator passed the result             else "оценщик не признал результат"
  4. no human action in the chain                else "участие человека" (DBM-D4)
  5. the records allow to say there was none     else "участие неизвестно" (DBM-D4)

Human actions the records show: a `released`, `reopened`, `cancelled` or repeated `claimed` event in the task history; an attempt
before the last one that ended `needs_clarification` (a chain goes on after it only by an answer); a policy evaluation with verdict
`human_gate` on any run (the run needed an approval). Unknown: no `created` event in the history, a run whose journal is incomplete, or
`policy_verdicts` not read for some run.

Cost (REQ-DBM-004): the sum of the reported credit of ALL runs of ALL trials, failed attempts included, divided by the accepted trials.
Runs with unknown credit are named, and the cost is then a lower bound. With no accepted trial there is no cost of an accepted result.
"""
import sys

NO_TERMINAL = "нет терминала"
HUMAN = "участие человека"
HUMAN_UNKNOWN = "участие неизвестно"
NOT_PASSED = "оценщик не признал результат"
HUMAN_EVENTS = ("released", "reopened", "cancelled")


def human_findings(read):
    """`(actions, unknown)`: what the platform records show a human did in the chain, and why they cannot be trusted to show all of it."""
    actions, unknown = [], []
    history = read.get("history") or []
    if not any(event.get("kind") == "created" for event in history):
        unknown.append("в истории задачи нет события created")
    claims = 0
    for event in history:
        kind = event.get("kind")
        if kind in HUMAN_EVENTS:
            actions.append(f"история задачи: {kind} (seq {event.get('seq')})")
        elif kind == "claimed":
            claims += 1
            if claims > 1:
                actions.append(f"история задачи: повторный захват (seq {event.get('seq')})")
    chain = read.get("chain") or []
    for attempt in chain[:-1]:
        if attempt.get("outcome") == "needs_clarification":
            actions.append(f"run {attempt['id']} закончился needs_clarification, цепочка продолжена")
    for run in chain + (read.get("extra_runs") or []):
        if run.get("journal_incomplete"):
            unknown.append(f"журнал run {run['id']} неполный")
        verdicts = run.get("policy_verdicts")
        if verdicts is None:
            unknown.append(f"оценки политики run {run['id']} не прочитаны")
        elif "human_gate" in verdicts:
            actions.append(f"run {run['id']} требовал одобрения политики")
    return actions, unknown


def judge(read, evaluator_passed):
    """The verdict on one trial: `{accepted, reason, human_actions, human_unknown}`."""
    actions, unknown = human_findings(read)
    last = read.get("last_attempt")
    if not read.get("terminal"):
        reason = NO_TERMINAL
    elif last["status"] != "completed":
        reason = f"последняя попытка {last['status']}"
    elif evaluator_passed is not True:
        reason = NOT_PASSED
    elif actions:
        reason = HUMAN
    elif unknown:
        reason = HUMAN_UNKNOWN
    else:
        reason = None
    return {"accepted": reason is None, "reason": reason, "human_actions": actions, "human_unknown": unknown}


def score(trials):
    """The two numbers of a run. `trials`: a list of `{"task_id", "read", "evaluator_passed"}`."""
    judged = [{"task_id": trial["task_id"], **judge(trial["read"], trial.get("evaluator_passed"))} for trial in trials]
    accepted = sum(1 for verdict in judged if verdict["accepted"])
    runs = [run for trial in trials for run in (trial["read"].get("chain") or []) + (trial["read"].get("extra_runs") or [])]
    total = round(sum(trial["read"]["credit"]["known"] for trial in trials), 6)
    unknown_runs = [run["id"] for run in runs if run.get("credit_unknown")]
    return {
        "trials": len(trials), "accepted": accepted, "share": f"{accepted} из {len(trials)}",
        "total_credit": total, "unknown_credit_runs": unknown_runs,
        "cost_per_accepted": round(total / accepted, 6) if accepted else None,
        "cost_is_lower_bound": bool(unknown_runs),
        "trial_verdicts": judged,
    }


if __name__ == "__main__":
    sys.exit("metric.py is a library: the 4.1 report calls score()")
