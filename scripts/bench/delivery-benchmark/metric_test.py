"""delivery-benchmark 2.2: the metric, tested through the real chain reader on the recorded answers of the stand.

Every scenario starts from the recording of a real task (see `chain_test.py`) and changes ONE recorded answer, the way the platform
would have answered in that scenario; `chain.read_chain` then reads it and `metric` judges what the reader returned. No test hands the
metric a typed-in verdict (principle 4b).
"""
import copy
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))

import chain  # noqa: E402
import chain_test  # noqa: E402
import metric  # noqa: E402

REPO, TASK, THIRD = chain_test.REPO, chain_test.TASK, chain_test.THIRD
RUN = f"/repos/{REPO}/agent-runs/{THIRD}"
HISTORY = f"/repos/{REPO}/tasks/{TASK}/history"
ATTEMPTS = f"/repos/{REPO}/tasks/{TASK}/attempts"
TOTAL_CREDIT = 7.49  # 1.55 + 1.56 + 4.38 + 0.0, from jq over the recorded journals (chain_test.EXPECTED)


def read(edits=None):
    """`chain.read_chain` over the recording, with `edits`: {path: function(body) -> body}."""
    edits = edits or {}
    return chain.read_chain(chain_test.recorded(lambda path, body: edits[path](copy.deepcopy(body)) if path in edits else body), REPO, TASK)


def completed(body):
    body["status"] = "completed"
    return body


def with_event(kind):
    def edit(body):
        body["events"].append({"seq": 999, "kind": kind, "run_id": None, "actor": "11111111-1111-1111-1111-111111111111", "data": {}, "recorded_at": "2026-11-11T15:00:00Z", "diagnostic": None, "journal": None})
        return body
    return edit


def trial(read_result, passed=True, **extra):
    return {"task_id": TASK, "read": read_result, "evaluator_passed": passed, **extra}


class MetricTest(unittest.TestCase):
    def verdict(self, read_result, passed=True):
        return metric.judge(read_result, passed)

    def test_a_clean_chain_that_completed_and_passed_is_accepted(self):
        verdict = self.verdict(read({RUN: completed}))
        self.assertEqual((verdict["accepted"], verdict["reason"]), (True, None), verdict)

    def test_the_recorded_chain_ends_failed_so_it_is_not_accepted_even_if_the_evaluator_passes_it(self):
        verdict = self.verdict(read(), passed=True)
        self.assertEqual((verdict["accepted"], verdict["reason"]), (False, "последняя попытка failed"))

    def test_success_after_a_human_answer_is_not_accepted_and_names_the_human(self):
        def clarified(body):
            body["chains"][0][0]["outcome"] = "needs_clarification"
            return body
        verdict = self.verdict(read({RUN: completed, ATTEMPTS: clarified}))
        self.assertEqual((verdict["accepted"], verdict["reason"]), (False, metric.HUMAN))
        self.assertIn("needs_clarification", verdict["human_actions"][0])

    def test_a_release_a_reopen_a_cancel_and_a_second_claim_in_the_task_history_are_human_actions(self):
        for kind in ("released", "reopened", "cancelled", "claimed"):
            verdict = self.verdict(read({RUN: completed, HISTORY: with_event(kind)}))
            self.assertEqual(verdict["reason"], metric.HUMAN, kind)

    def test_a_policy_evaluation_that_needed_a_human_gate_is_a_human_action(self):
        def gated(body):
            body[0]["verdict"] = "human_gate"
            return body
        verdict = self.verdict(read({RUN: completed, f"{RUN}/policy-evaluations": gated}))
        self.assertEqual(verdict["reason"], metric.HUMAN)

    def test_records_that_cannot_show_the_absence_of_a_human_make_the_trial_unknown_not_accepted(self):
        no_created = lambda body: {**body, "events": [event for event in body["events"] if event["kind"] != "created"]}
        incomplete = lambda body: {**body, "journal_incomplete": True}
        for name, edits in {"no created event": {HISTORY: no_created}, "journal incomplete": {f"/repos/{REPO}/agent-runs/{chain_test.FIRST}": incomplete}}.items():
            verdict = self.verdict(read({RUN: completed, **edits}))
            self.assertEqual((verdict["accepted"], verdict["reason"]), (False, metric.HUMAN_UNKNOWN), name)
        unread = read({RUN: completed})
        unread["chain"][0]["policy_verdicts"] = None
        self.assertEqual(self.verdict(unread)["reason"], metric.HUMAN_UNKNOWN, "approvals not read")

    def test_a_known_human_action_is_named_before_an_unknown(self):
        incomplete = lambda body: {**body, "journal_incomplete": True}
        verdict = self.verdict(read({RUN: completed, HISTORY: with_event("released"), f"/repos/{REPO}/agent-runs/{chain_test.FIRST}": incomplete}))
        self.assertEqual(verdict["reason"], metric.HUMAN, "what the records show is not hidden behind what they cannot show")
        self.assertTrue(verdict["human_unknown"], "the unknown is still reported")

    def test_the_runner_ledger_cannot_make_a_trial_accepted(self):
        result = metric.score([trial(read(), runner_says="success", runner_status="accepted")])
        self.assertEqual((result["accepted"], result["trial_verdicts"][0]["reason"]), (0, "последняя попытка failed"))

    def test_an_evaluator_that_did_not_finish_or_failed_is_not_a_pass(self):
        for passed in (None, False):
            self.assertEqual(self.verdict(read({RUN: completed}), passed)["reason"], metric.NOT_PASSED, passed)

    def test_a_chain_without_a_terminal_stays_in_the_denominator(self):
        running = lambda body: {**body, "status": "running"}
        result = metric.score([trial(read({RUN: running})), trial(read({RUN: completed}))])
        self.assertEqual((result["trials"], result["accepted"], result["share"]), (2, 1, "1 из 2"))
        self.assertEqual(result["trial_verdicts"][0]["reason"], metric.NO_TERMINAL)

    def test_no_accepted_trial_shows_the_total_and_no_cost_of_an_accepted_result(self):
        result = metric.score([trial(read()) for _ in range(24)])
        self.assertEqual((result["share"], result["cost_per_accepted"]), ("0 из 24", None))
        self.assertEqual(result["total_credit"], round(24 * TOTAL_CREDIT, 6))

    def test_the_cost_of_an_accepted_result_includes_the_failed_attempts_of_every_trial(self):
        result = metric.score([trial(read({RUN: completed})), trial(read())])
        self.assertEqual((result["accepted"], result["total_credit"]), (1, round(2 * TOTAL_CREDIT, 6)))
        self.assertEqual(result["cost_per_accepted"], round(2 * TOTAL_CREDIT, 6), "all credit of both trials over the ONE accepted trial")
        self.assertFalse(result["cost_is_lower_bound"])

    def test_a_run_without_a_receipt_is_named_and_the_cost_is_a_lower_bound(self):
        def no_credit(body):
            for entry in body["entries"]:
                if entry["kind"] == "model_response":
                    entry["body"]["usage"].pop("credit", None)
                    break
            return body
        journal = f"{RUN}/journal"
        result = metric.score([trial(read({RUN: completed, journal: no_credit}))])
        self.assertEqual(result["unknown_credit_runs"], [THIRD])
        self.assertTrue(result["cost_is_lower_bound"])
        self.assertEqual(result["accepted"], 1)


if __name__ == "__main__":
    unittest.main()
