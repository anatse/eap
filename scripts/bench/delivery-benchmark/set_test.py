#!/usr/bin/env python3
"""Tests of the benchmark set loader and of the real sets/v1.json (delivery-benchmark 1.2; REQ-DBM-001).

Run: python3 -I scripts/bench/delivery-benchmark/set_test.py (part of the `delivery-benchmark-tool` task).
Every test starts from the real v1.json, evaluate.sh, 3.1-sample.json and the platform task texts in the checkout and
changes a copy of what it needs; nothing is retyped here. The one gap: the base-commit check needs the commits in the
checkout and is skipped, visibly, when they are absent (a shallow clone).
"""
import copy
import importlib.util
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).parent
ROOT = HERE.parents[2]
spec = importlib.util.spec_from_file_location("setfile", HERE / "setfile.py")
setfile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(setfile)

V1 = HERE / "sets/v1.json"
TEXTS = HERE / "sets/v1.task-texts.json"
SAMPLE = ROOT / "openspec/changes/context-ab-eval/evidence/3.1-sample.json"
EVALUATE = HERE / "evaluate.sh"


def real():
    return json.loads(V1.read_text())


def written(doc):
    handle = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
    json.dump(doc, handle)
    handle.close()
    return handle.name


def task_of(doc, code):
    return next(t for t in doc["tasks"] if t["code"] == code)


class RealSet(unittest.TestCase):
    def test_v1_loads_with_the_eight_tasks_of_the_frozen_sample(self):
        doc = setfile.load_set(V1)
        sample = json.loads(SAMPLE.read_text())["tasks"]
        self.assertEqual([t["code"] for t in doc["tasks"]], [t["code"] for t in sample])
        for entry in sample:
            task = task_of(doc, entry["code"])
            self.assertEqual(task["class"], entry["class"])
            self.assertTrue(task["base"].startswith(entry["base"]) and task["merge"].startswith(entry["merge"]), entry["code"])

    def test_v1_merge_and_red_tests_are_the_ones_the_evaluator_runs(self):
        rows = {}
        for line in EVALUATE.read_text().splitlines():
            match = re.match(r'\s+(\w+)\) echo "([0-9a-f]{40})\|([^|]+)\|([^|]+)\|([^"]+)" ;;', line)
            if match:
                rows[match.group(1)] = (match.group(2), match.group(3), match.group(5).split())
        doc = setfile.load_set(V1)
        self.assertEqual(sorted(rows), sorted(t["code"] for t in doc["tasks"]))
        for task in doc["tasks"]:
            self.assertEqual((task["merge"], task["crate"], task["tests"]), rows[task["code"]], task["code"])

    def test_the_base_of_every_task_is_the_first_parent_of_its_merge(self):
        doc = setfile.load_set(V1)
        for task in doc["tasks"]:
            done = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "--verify", "-q", task["merge"] + "^1"], capture_output=True, text=True)
            if done.returncode != 0:
                self.skipTest(f"commit {task['merge']} is not in this checkout (shallow clone?)")
            self.assertEqual(done.stdout.strip(), task["base"], task["code"])

    def test_the_name_flag_follows_the_platform_text_of_the_task(self):
        doc, texts = setfile.load_set(V1), json.loads(TEXTS.read_text())
        setfile.check_name_flags(doc, texts)
        import hashlib
        for task in doc["tasks"]:
            recorded = texts["tasks"][task["code"]]
            self.assertEqual(task["task_id"], recorded["task_id"])
            self.assertEqual(hashlib.sha256(recorded["description"].encode()).hexdigest(), recorded["description_sha256"])
            self.assertEqual(task["task_text_sha256"], recorded["description_sha256"], task["code"])

    def test_a_flag_set_by_hand_against_the_task_text_is_refused(self):
        doc, texts = real(), json.loads(TEXTS.read_text())
        task_of(doc, "mar31")["name_in_text"] = True
        with self.assertRaisesRegex(setfile.SetError, "mar31"):
            setfile.check_name_flags(doc, texts)

    def test_a_name_is_found_as_a_whole_word_only(self):
        self.assertTrue(setfile.name_in_text("add the `get_change_set` tool", ["get_change_set"]))
        self.assertFalse(setfile.name_in_text("the revisions are listed", ["revision"]))
        self.assertTrue(setfile.name_in_text("a revision column", ["revision"]))


class Eligibility(unittest.TestCase):
    def test_a_task_with_a_weak_model_result_without_a_human_is_refused_and_named(self):
        doc = real()
        task_of(doc, "mar12")["reference_runs"][0]["model_id"] = doc["weak_models"][0]
        with self.assertRaisesRegex(setfile.SetError, r"mar12.*weak model.*308c41e3"):
            setfile.load_set(written(doc))

    def test_an_unknown_human_involvement_does_not_save_a_weak_result(self):
        doc = real()
        run = task_of(doc, "peb21")["reference_runs"][0]
        run.update(model_id=doc["weak_models"][0], human_involved=None)
        with self.assertRaisesRegex(setfile.SetError, "peb21"):
            setfile.load_set(written(doc))

    def test_a_weak_result_that_a_human_took_part_in_does_not_exclude_the_task(self):
        doc = real()
        run = task_of(doc, "peb21")["reference_runs"][0]
        run.update(model_id=doc["weak_models"][0], human_involved=True)
        setfile.load_set(written(doc))

    def test_an_empty_weak_model_list_is_refused_not_taken_as_nobody_is_weak(self):
        doc = real()
        doc["weak_models"] = []
        with self.assertRaisesRegex(setfile.SetError, "weak_models"):
            setfile.load_set(written(doc))

    def test_a_task_with_no_recorded_run_is_not_refused(self):
        self.assertEqual(task_of(setfile.load_set(V1), "mar71")["reference_runs"], [])


class Versions(unittest.TestCase):
    def test_sets_of_different_versions_are_not_compared_and_both_are_named(self):
        first, second = real(), real()
        second["version"] = "v2"
        with self.assertRaisesRegex(setfile.SetError, "v1.*v2"):
            setfile.compare_sets(first, second)

    def test_the_same_version_compares(self):
        self.assertTrue(setfile.compare_sets(real(), real()))

    def test_a_malformed_version_is_refused(self):
        doc = real()
        doc["version"] = "latest"
        with self.assertRaisesRegex(setfile.SetError, "version"):
            setfile.load_set(written(doc))


class Shape(unittest.TestCase):
    def test_a_behaviour_task_carries_no_name_flag_and_a_new_name_task_always_does(self):
        doc = real()
        task_of(doc, "mar12")["name_in_text"] = False
        with self.assertRaisesRegex(setfile.SetError, "mar12"):
            setfile.load_set(written(doc))
        doc = real()
        task_of(doc, "mar31")["name_in_text"] = None
        with self.assertRaisesRegex(setfile.SetError, "mar31"):
            setfile.load_set(written(doc))

    def test_a_task_without_a_red_test_or_with_a_short_id_is_refused(self):
        doc = real()
        task_of(doc, "peb21")["tests"] = []
        with self.assertRaisesRegex(setfile.SetError, "peb21"):
            setfile.load_set(written(doc))
        doc = real()
        task_of(doc, "peb15")["merge"] = "dd8fd2810"
        with self.assertRaisesRegex(setfile.SetError, "peb15"):
            setfile.load_set(written(doc))

    def test_the_groups_of_the_report_add_up_to_the_set(self):
        doc = setfile.load_set(V1)
        groups = [setfile.group_of(t) for t in doc["tasks"]]
        self.assertEqual(groups.count("behaviour"), 2)
        self.assertEqual(groups.count("name named") + groups.count("name not named"), 6)


if __name__ == "__main__":
    unittest.main(verbosity=2)
