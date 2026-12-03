#!/usr/bin/env python3
"""Tests of the delivery-benchmark runner against the stub backend.

Run: python3 -I scripts/bench/delivery-benchmark/runner_test.py (the `delivery-benchmark-tool` task of .platform/tasks.yaml).
The module under test is ALWAYS the runner.py next to this file, never a copy: there is no override, so a mutation of
runner.py is what these tests see (moved from context-ab-eval/evidence/3.1-runner-test.py, task delivery-benchmark 1.1).
"""
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).parent
sys.dont_write_bytecode = True  # no __pycache__ next to the tool in the checkout
spec = importlib.util.spec_from_file_location("runner", HERE / "runner.py")
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)

SAMPLE = {"tasks": [
    {"code": "aaa", "task_prefix": "11111111", "class": "behaviour", "base": "b1", "merge": "m1", "sandbox_repo_id": "repo-a"},
    {"code": "bbb", "task_prefix": "22222222", "class": "new-name", "base": "b2", "merge": "m2", "sandbox_repo_id": "repo-b"},
]}
ARMS = {"arms": {"compiled": {"profile_id": "p-compiled", "profile_version": 1, "skill_tags": ["coding", "ab-c"]},
                 "legacy": {"profile_id": "p-legacy", "profile_version": 1, "skill_tags": ["coding", "ab-l"]}}, "repeats": 3}


class Case(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.ledger, self.out, self.state = self.dir / "ledger.jsonl", self.dir / "out", self.dir / "stub.json"

    def backend(self, script=None, crash=None):
        return runner.StubBackend(self.state, script, crash)

    def go(self, script=None, crash=None):
        return runner.run(SAMPLE, ARMS, self.ledger, self.out, self.backend(script, crash))

    def finals(self):
        events = runner.read_ledger(self.ledger)
        return {e["slot"]: e for e in events if e["event"] in runner.FINAL}

    def test_two_tasks_give_six_runs_each_three_per_arm(self):
        self.assertEqual(self.go(), runner.EXIT_OK)
        finals = self.finals()
        self.assertEqual(len(finals), 12)
        for code in ("aaa", "bbb"):
            for arm in ("compiled", "legacy"):
                self.assertEqual(sum(1 for s in finals if s.startswith(f"{code}|{arm}|")), 3)
        creates = json.loads(self.state.read_text())["creates"]
        self.assertEqual(sorted(creates.values()), [1] * 12, "one task per slot")

    def test_a_crash_after_the_platform_created_a_task_is_repaired_without_a_second_task(self):
        with self.assertRaises(runner.Crash):
            self.go(crash=5)
        self.assertEqual(self.go(), runner.EXIT_OK)
        self.assertEqual(len(self.finals()), 12)
        creates = json.loads(self.state.read_text())["creates"]
        self.assertEqual(sorted(creates.values()), [1] * 12, "the task created before the death was adopted, not created again")

    def test_a_stopped_run_continues_where_it_stopped_and_finished_slots_are_not_run_again(self):
        self.assertEqual(self.go(script={"outcomes": {"aaa|legacy|2|1": "model_limit"}}), runner.EXIT_PAUSED)
        done_before = set(self.finals())
        self.assertTrue(0 < len(done_before) < 12)
        self.assertEqual(self.go(), runner.EXIT_OK)
        finals = self.finals()
        self.assertEqual(len(finals), 12)
        self.assertTrue(done_before <= set(finals))
        self.assertEqual(finals["aaa|legacy|2"]["attempt"], 2, "the paused slot got its second attempt")
        creates = json.loads(self.state.read_text())["creates"]
        self.assertEqual(len(creates), 13, "12 slots plus the second attempt of the paused one")

    def test_a_second_invocation_after_a_complete_run_does_nothing(self):
        self.go()
        before = self.ledger.read_text()
        self.assertEqual(self.go(), runner.EXIT_OK)
        self.assertEqual(self.ledger.read_text(), before, "finished slots are not run again")

    def test_arms_with_different_tool_lists_are_refused_and_nothing_is_created(self):
        script = {"tools": {"p-compiled": ["read_file"], "p-legacy": ["read_file", "run_command"]}}
        self.assertEqual(self.go(script=script), runner.EXIT_GUARD)
        self.assertFalse(self.state.exists() or runner.read_ledger(self.ledger))

    def test_both_arms_get_the_same_title_description_and_nothing_names_the_arm(self):
        self.go()
        for task in json.loads(self.state.read_text())["tasks"].values():
            blob = (task["title"] + task["description"]).lower()
            self.assertNotIn("compiled", blob)
            self.assertNotIn("legacy", blob)
        by_repo = {}
        for task in json.loads(self.state.read_text())["tasks"].values():
            by_repo.setdefault(task["repo"], set()).add(task["title"].split("] ", 1)[1] + task["description"])
        self.assertTrue(all(len(texts) == 1 for texts in by_repo.values()), "one text per task for every arm and repeat")

    def test_dropped_and_paused_runs_are_listed_and_not_averaged(self):
        self.go(script={"outcomes": {"aaa|compiled|1|1": "failed"}})
        text = runner.report(SAMPLE, ARMS, self.ledger)
        self.assertIn("aaa|compiled|1 [dropped:", text)
        self.assertIn("compiled: finished 5", text)
        self.assertIn("legacy: finished 6", text)

    def test_an_unconfigured_arm_is_refused(self):
        arms = json.loads(json.dumps(ARMS))
        arms["arms"]["legacy"]["profile_id"] = None
        self.assertEqual(runner.run(SAMPLE, arms, self.ledger, self.out, self.backend()), runner.EXIT_BAD_INPUT)

    def test_a_manifest_for_the_evaluator_is_written_for_every_finished_run_only(self):
        self.go(script={"outcomes": {"bbb|legacy|1|1": "failed"}})
        names = sorted(p.name for p in self.out.glob("*.manifest.json"))
        self.assertEqual(len(names), 11)
        self.assertNotIn("bbb-legacy-1.manifest.json", names)


if __name__ == "__main__":
    unittest.main(verbosity=2)
