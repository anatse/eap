"""delivery-benchmark 2.3: pinned configuration, mixed runs and the comparison, through the real chain reader on the recorded stand answers.

The observed profile, deployment and runs come from `chain.read_chain` over the recording (see `chain_test.py`); a scenario changes ONE
recorded answer, the way the platform would have answered in it. The pin is built from the values the recording really holds.
"""
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))

import chain_test  # noqa: E402
import config  # noqa: E402
import metric_test  # noqa: E402
import setfile  # noqa: E402

READ, RUN, THIRD, REPO = metric_test.read, metric_test.RUN, metric_test.THIRD, chain_test.REPO
IMAGE = "localhost/enterprise-git-platform/managed-agent-worker@sha256:" + "b5" * 32
SET = json.loads((Path(__file__).parent / "sets" / "v1.json").read_text())
PINNED = {"set_version": "v1", "deployment_id": "924e1634-31a1-4631-9d52-36cabf8fbdd9", "deployment_version": 11,
          "profile_id": "openai-compatible-coding-worker", "profile_version": 67, "process_definition_version": "weak-model-cycle@3",
          "worker_image_digest": IMAGE, "tool_list_hash": "a1b2c3d4e5f6", "platform_snapshot_digest": "95b9f38f", "tool_commit": "f5544503"}


def same_image(run_id):
    return IMAGE


def trial(code, read=None, passed=True):
    return {"code": code, "task_id": f"task-of-{code}", "read": read or READ(), "evaluator_passed": passed}


def run_of(trials, pinned=PINNED, image=same_image, version="v1"):
    return config.report({**SET, "version": version}, pinned, trials, image)


class PinTest(unittest.TestCase):
    def path(self):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory, True)
        return directory / "config.json"

    def test_the_configuration_is_written_once_and_a_second_identical_pin_is_a_no_op(self):
        path = self.path()
        config.pin(path, PINNED)
        self.assertEqual(json.loads(path.read_text()), PINNED)
        self.assertEqual(config.pin(path, PINNED), PINNED)

    def test_a_different_configuration_cannot_be_pinned_over_the_first_and_the_fields_are_named(self):
        path = self.path()
        config.pin(path, PINNED)
        with self.assertRaises(config.ConfigError) as caught:
            config.pin(path, {**PINNED, "worker_image_digest": "x@sha256:" + "0" * 64, "profile_version": 68})
        self.assertIn("worker_image_digest", str(caught.exception))
        self.assertIn("profile_version", str(caught.exception))
        self.assertEqual(json.loads(path.read_text()), PINNED, "the pin must be untouched")

    def test_an_incomplete_configuration_is_not_pinned(self):
        path = self.path()
        with self.assertRaises(config.ConfigError) as caught:
            config.pin(path, {k: v for k, v in PINNED.items() if k != "tool_list_hash"})
        self.assertIn("tool_list_hash", str(caught.exception))
        self.assertFalse(path.exists())


class MixedRunTest(unittest.TestCase):
    def test_a_trial_that_ran_with_the_pinned_configuration_does_not_make_the_run_mixed(self):
        result = run_of([trial("mar12"), trial("mar31")])
        self.assertEqual((result["mixed"], result["findings"]), (False, []), result)

    def test_a_profile_version_published_in_the_middle_of_the_run_makes_it_mixed_and_names_the_trial_and_run(self):
        newer = lambda body: {**body, "profile_version": 68}
        result = run_of([trial("mar12"), trial("mar31", READ({RUN: newer}))])
        self.assertTrue(result["mixed"])
        self.assertIn({"code": "mar31", "run": THIRD, "field": "profile_version", "pinned": 67, "seen": 68}, result["findings"])
        self.assertEqual(result["overall"]["trials"], 2, "a mixed run still shows its numbers")

    def test_a_deployment_version_change_seen_in_the_task_history_makes_the_run_mixed(self):
        def redeployed(body):
            for event in body["events"]:
                if event["kind"] == "dispatched":
                    event["data"]["deployment_version"] = 12
            return body
        result = run_of([trial("mar12", READ({f"/repos/{REPO}/tasks/{chain_test.TASK}/history": redeployed}))])
        self.assertEqual([f["field"] for f in result["findings"]], ["deployment_version"])

    def test_a_swapped_worker_image_is_seen_because_the_digest_comes_from_the_run_not_from_the_profile(self):
        swapped = lambda run_id: "localhost/enterprise-git-platform/managed-agent-worker@sha256:" + "ff" * 32 if run_id == THIRD else IMAGE
        result = run_of([trial("mar12")], image=swapped)
        self.assertTrue(result["mixed"])
        finding = [f for f in result["findings"] if f["field"] == "worker_image_digest"][0]
        self.assertEqual((finding["run"], finding["pinned"]), (THIRD, IMAGE))

    def test_a_digest_that_cannot_be_read_is_unverified_and_not_a_match(self):
        result = run_of([trial("mar12")], image=lambda run_id: None)
        self.assertFalse(result["mixed"])
        self.assertIn("worker_image_digest", result["unverified"])

    def test_fields_the_platform_does_not_give_per_run_are_always_listed_as_unverified(self):
        result = run_of([trial("mar12")])
        for field in config.NOT_OBSERVABLE_PER_RUN:
            self.assertIn(field, result["unverified"])


class PodImageTest(unittest.TestCase):
    """`fixtures/pod-image/` holds the real output of the kubectl command for a real managed run of the stand."""
    DIR = Path(__file__).parent / "fixtures" / "pod-image"
    RUN = "87620cdb-4b98-4e8d-8c3d-85ed2b727f69"

    def recorded(self, run_id):
        return (self.DIR / f"{run_id}.txt").read_text()

    def test_the_digest_is_the_image_id_of_the_runs_own_pod(self):
        digest = config.pod_image_digest(self.RUN, kubectl=self.recorded)
        self.assertEqual(digest, "localhost/enterprise-git-platform/managed-agent-worker@sha256:b5fc28c7d69f7b55188949bc054665e9a07c2c1c25e26ce20d31df3c3c57d20f")

    def test_a_run_whose_pod_is_gone_has_no_digest_and_is_not_guessed_from_anywhere(self):
        self.assertIsNone(config.pod_image_digest("gone-run", kubectl=self.recorded))

    def test_the_pod_is_looked_up_by_the_label_the_controller_sets_on_the_managed_run(self):
        """The label name is the one a real managed-agent pod carries (`platform.example/managed-run`, seen with `kubectl get pod -o json`)."""
        from unittest import mock
        with mock.patch.object(config.subprocess, "run") as run:
            run.return_value.stdout = ""
            config.kubectl_output(self.RUN)
        command = run.call_args[0][0]
        self.assertIn(f"platform.example/managed-run={self.RUN}", command)
        self.assertEqual(command[:2], ["kubectl", "-n"])

    def test_two_images_under_one_run_never_equal_one_pin(self):
        two = lambda run_id: "a@sha256:" + "1" * 64 + "\nb@sha256:" + "2" * 64 + "\n"
        self.assertNotIn(config.pod_image_digest(self.RUN, kubectl=two), ("a@sha256:" + "1" * 64, "b@sha256:" + "2" * 64))


class GroupsAndCompareTest(unittest.TestCase):
    def accepted(self):
        return READ({RUN: metric_test.completed})

    def test_the_numbers_are_split_into_behaviour_named_and_not_named(self):
        result = run_of([trial("mar12", self.accepted()), trial("peb21"), trial("mar31", self.accepted()), trial("mro12")])
        groups = result["groups"]
        self.assertEqual([(name, groups[name]["trials"]) for name in config.GROUPS], [("поведение", 2), ("имя названо", 0), ("имя не названо", 2)])
        self.assertEqual((groups["поведение"]["accepted"], groups["имя не названо"]["accepted"]), (1, 1))

    def test_a_trial_of_a_task_outside_the_set_is_refused(self):
        with self.assertRaises(config.ConfigError):
            run_of([trial("zzz999")])

    def test_runs_of_different_set_versions_are_not_compared_and_both_versions_are_named(self):
        with self.assertRaises(config.ConfigError) as caught:
            config.compare(run_of([trial("mar12")]), run_of([trial("mar12")], version="v2"))
        self.assertIn("v1", str(caught.exception))
        self.assertIn("v2", str(caught.exception))

    def test_a_mixed_run_is_not_compared_and_the_finding_is_named(self):
        newer = lambda body: {**body, "profile_version": 68}
        mixed = run_of([trial("mar12", READ({RUN: newer}))])
        with self.assertRaises(config.ConfigError) as caught:
            config.compare(run_of([trial("mar12")]), mixed)
        self.assertIn("second run is mixed", str(caught.exception))
        self.assertIn("profile_version", str(caught.exception))

    def test_a_comparison_shows_both_runs_the_difference_by_group_and_names_the_one_differing_digest(self):
        other_image = "localhost/enterprise-git-platform/managed-agent-worker@sha256:" + "aa" * 32
        before = run_of([trial("mar12"), trial("mar31"), trial("mro12")])
        after = run_of([trial("mar12", self.accepted()), trial("mar31", self.accepted()), trial("mro12")],
                       pinned={**PINNED, "worker_image_digest": other_image}, image=lambda run_id: other_image)
        result = config.compare(before, after)
        self.assertEqual(result["config_differences"], ["worker_image_digest"])
        self.assertEqual((result["first"]["overall"]["accepted"], result["second"]["overall"]["accepted"]), (0, 2))
        self.assertEqual(result["difference"]["overall"]["share_points"], 66.7)
        self.assertEqual(result["difference"]["groups"]["поведение"]["share_points"], 100.0)
        self.assertEqual(result["difference"]["groups"]["имя не названо"]["share_points"], 50.0)
        self.assertIsNone(result["difference"]["overall"]["cost_per_accepted"], "the first run accepted nothing: no cost to subtract")
        self.assertIsNone(result["difference"]["groups"]["имя названо"]["share_points"], "an empty group has no share")

    def test_the_cost_difference_is_a_lower_bound_if_either_cost_is(self):
        no_credit = lambda body: {**body, "entries": [dict(e, body=dict(e["body"], usage={}) if e["kind"] == "model_response" else e.get("body")) for e in body["entries"]]}
        a = run_of([trial("mar12", self.accepted())])
        b = run_of([trial("mar12", READ({RUN: metric_test.completed, f"{RUN}/journal": no_credit}))])
        result = config.compare(a, b)
        self.assertTrue(result["difference"]["overall"]["cost_is_lower_bound"])


if __name__ == "__main__":
    unittest.main()
