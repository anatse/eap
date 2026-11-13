"""delivery-benchmark 2.1: the chain reader, tested on a RECORDING of the real REST answers of the stand.

`fixtures/chain-3-failed-attempts/` was recorded by `record_chain_fixture.py` from the task of a live run (three failed
attempts of a managed profile chained by `parent_run_id`, and a fourth run of the same task that never started). No answer
here is typed by hand (principle 4b: the test exercises the real reader on real answers). The expected credits below were
computed separately, with `jq`, from the same recorded journals, not with `chain.py`.
"""
import copy
import json
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))

import chain  # noqa: E402

FIXTURE = Path(__file__).parent / "fixtures" / "chain-3-failed-attempts"
REPO = "b55623ed-10b1-414b-8985-3f8da06df039"
TASK = "3ccbb660-2f5c-4edf-a7c0-f582a778e6f7"
FIRST, SECOND, THIRD, NEVER = "b1ec0776-6458-437f-bc45-772cedfc56e2", "431f9a48-73a9-44dc-8b0e-b74c75e40f74", "0f22c013-afa5-45ef-b5b5-17b7f619515e", "7b72541b-1662-4e24-ae64-7298b04490cb"
# jq over the recorded journals: sum of usage.credit of the model_response entries, and how many there are.
EXPECTED = {FIRST: (1.55, 10), SECOND: (1.56, 16), THIRD: (4.38, 28), NEVER: (0.0, 0)}


def recorded(edit=None):
    """A `get` that serves the recorded answers; `edit(path, body)` may alter one answer, to build a variant of the recording."""
    index = json.loads((FIXTURE / "index.json").read_text())

    def get(path):
        body = json.loads((FIXTURE / index[path]).read_text())
        return edit(path, body) if edit else body
    return get


class ChainReaderTest(unittest.TestCase):
    def test_the_fixture_is_a_recording_of_the_real_answers(self):
        index = json.loads((FIXTURE / "index.json").read_text())
        self.assertEqual(len(index), 18)
        attempts = json.loads((FIXTURE / index[f"/repos/{REPO}/tasks/{TASK}/attempts"]).read_text())
        # the real shape: a list of chains, each a list of attempts with the keys the server gives
        self.assertEqual([len(c) for c in attempts["chains"]], [3, 1])
        self.assertIn("failure", attempts["chains"][0][0])
        self.assertIn("next_after_seq", json.loads((FIXTURE / index[f"/repos/{REPO}/agent-runs/{SECOND}/journal"]).read_text()))

    def test_the_chain_is_read_by_parent_and_ends_at_the_last_attempt(self):
        result = chain.read_chain(recorded(), REPO, TASK)
        self.assertEqual([run["id"] for run in result["chain"]], [FIRST, SECOND, THIRD])
        self.assertEqual(result["last_attempt"]["id"], THIRD, "the result is the LAST attempt, not the first")
        self.assertEqual((result["last_attempt"]["status"], result["last_attempt"]["failure_class"]), ("failed", "test_not_red"))
        self.assertTrue(result["terminal"])
        self.assertEqual([run["id"] for run in result["extra_runs"]], [NEVER], "a second chain of the task is reported apart")

    def test_every_run_credit_is_summed_across_all_journal_pages(self):
        result = chain.read_chain(recorded(), REPO, TASK)
        for run in result["chain"] + result["extra_runs"]:
            credit, responses = EXPECTED[run["id"]]
            self.assertEqual((run["credit"], run["model_responses"], run["responses_with_credit"], run["credit_unknown"]), (credit, responses, responses, False), run["id"])

    def test_failed_attempts_count_toward_the_credit_of_the_trial(self):
        result = chain.read_chain(recorded(), REPO, TASK)
        self.assertEqual(result["credit"], {"known": round(1.55 + 1.56 + 4.38, 6), "unknown_runs": 0, "lower_bound": False})

    def test_a_run_that_never_started_costs_nothing_and_is_known(self):
        never = next(run for run in chain.read_chain(recorded(), REPO, TASK)["extra_runs"])
        self.assertEqual((never["status"], never["credit"], never["credit_unknown"]), ("created", 0.0, False))

    def test_a_response_without_credit_makes_the_run_unknown_and_the_total_a_lower_bound(self):
        def drop_one_credit(path, body):
            if path.endswith(f"/agent-runs/{SECOND}/journal"):
                for entry in body["entries"]:
                    if entry["kind"] == "model_response":
                        entry["body"]["usage"].pop("credit")
                        break
            return body
        result = chain.read_chain(recorded(drop_one_credit), REPO, TASK)
        second = next(run for run in result["chain"] if run["id"] == SECOND)
        self.assertEqual((second["credit_unknown"], second["responses_with_credit"], second["model_responses"]), (True, 15, 16))
        self.assertTrue(result["credit"]["lower_bound"])
        self.assertEqual(result["credit"]["unknown_runs"], 1)
        self.assertLess(second["credit"], 1.56, "the known part is still summed")

    def test_an_incomplete_journal_makes_the_run_unknown(self):
        def incomplete(path, body):
            if path.endswith(f"/agent-runs/{THIRD}"):
                body["journal_incomplete"] = True
            return body
        result = chain.read_chain(recorded(incomplete), REPO, TASK)
        self.assertEqual([run["credit_unknown"] for run in result["chain"]], [False, False, True])

    def test_a_chain_whose_last_attempt_is_still_running_has_no_terminal(self):
        def running(path, body):
            if path.endswith(f"/agent-runs/{THIRD}"):
                body["status"] = "running"
            return body
        result = chain.read_chain(recorded(running), REPO, TASK)
        self.assertFalse(result["terminal"])
        self.assertEqual(result["no_terminal_reason"], "the last attempt is running")

    def test_the_history_of_the_task_is_carried_whole(self):
        result = chain.read_chain(recorded(), REPO, TASK)
        self.assertEqual([event["seq"] for event in result["history"]], list(range(1, len(result["history"]) + 1)))
        self.assertIn("run_finished", {event["kind"] for event in result["history"]})

    def test_a_run_of_a_second_chain_counts_toward_the_credit_when_it_cost_something(self):
        def second_chain_ran(path, body):
            if path.endswith(f"/agent-runs/{NEVER}"):
                body["started_at"] = "2026-11-11T14:30:00Z"
            if path.endswith(f"/agent-runs/{NEVER}/journal"):
                body["entries"] = [{"seq": 1, "kind": "model_response", "body": {"usage": {"credit": 2.0}}}]
            return body
        result = chain.read_chain(recorded(second_chain_ran), REPO, TASK)
        self.assertEqual(result["credit"]["known"], round(1.55 + 1.56 + 4.38 + 2.0, 6))
        self.assertEqual([run["id"] for run in result["extra_runs"]], [NEVER])

    def test_a_chain_that_is_not_one_line_is_refused(self):
        def fork(path, body):
            if path.endswith("/attempts"):
                body = copy.deepcopy(body)
                body["chains"][0][2]["parent_run_id"] = body["chains"][0][0]["id"]
            return body
        with self.assertRaises(ValueError):
            chain.read_chain(recorded(fork), REPO, TASK)


if __name__ == "__main__":
    unittest.main()
