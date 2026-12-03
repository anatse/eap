"""delivery-benchmark 4.1: the baseline orchestrator, tested with the REAL `Platform.attempts`, `settled`, `chain.read_chain`, `metric` and
`config` over the recorded answers of the stand (see `chain_test.py`). Only what a test cannot have is replaced: creating tasks (an in-memory
store keyed by the marker, like the platform's list), the pod digest, the evaluator, the clock. A scenario changes ONE recorded answer."""
import argparse
import copy
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))

import baseline  # noqa: E402
import chain_test  # noqa: E402
import config  # noqa: E402
import config_test  # noqa: E402

REPO, TASK, THIRD, FIRST, SECOND, NEVER = chain_test.REPO, chain_test.TASK, chain_test.THIRD, chain_test.FIRST, chain_test.SECOND, chain_test.NEVER
SET = config_test.SET
SANDBOXES = {task["code"]: REPO for task in SET["tasks"]}  # the recording holds one real task: every sandbox points at its repository
TEXTS = {"tasks": {task["code"]: {"title": f"title of {task['code']}", "description": f"description of {task['code']}"} for task in SET["tasks"]}}
ATTEMPTS = f"/repos/{REPO}/tasks/{TASK}/attempts"
HISTORY = f"/repos/{REPO}/tasks/{TASK}/history"
PUBLISHED = f"published commit {'a' * 40} in agent/managed/{THIRD} as merge request 73ecd8fd-eef2-42d1-8feb-c0e5e5619eed"  # the shape the platform wrote for a real run


class FakePlatform(baseline.Platform):
    """The real REST reading code over the recording; creating a task is an in-memory list searched by the marker."""

    def __init__(self, edit=None, digests=None):
        super().__init__("http://unused", "x")
        self.served = chain_test.recorded(edit)
        self.tasks, self.created, self.digest_calls, self.changes_seen = {}, 0, [], []
        self.digests = digests or {}

    def get(self, path):
        if path.endswith("/tasks") and path.startswith("/repos/"):
            return [{"id": task_id, "title": title} for title, task_id in self.tasks.items()]
        return self.served(path)

    def create_task(self, repo, title, description, tags, change_id):
        self.created += 1
        self.changes_seen.append((repo, change_id))
        self.tasks[title] = TASK  # every created task is the recorded one, so every read works on real answers
        return TASK

    def pod_digest(self, run_id):
        self.digest_calls.append(run_id)
        return self.digests.get(run_id, config_test.IMAGE)


def completed_and_published(path, body):
    if path == ATTEMPTS:
        body["chains"][0][-1]["status"] = "completed"
        body["chains"][0][-1]["summary"] = PUBLISHED
    if path == f"/repos/{REPO}/agent-runs/{THIRD}":
        body["status"] = "completed"  # the run itself says the same as the attempts list, as it does on the platform
    return body


def completed_without_publishing(path, body):
    if path == ATTEMPTS:
        body["chains"][0][-1]["status"] = "completed"
    return body


def still_running(path, body):
    if path == ATTEMPTS:
        body["chains"][0][-1]["status"] = "running"
    return body


class Clock:
    def __init__(self):
        self.now = 0.0

    def __call__(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


class BaselineTest(unittest.TestCase):
    def setUp(self):
        self.dir = self.scratch()
        (self.dir / "pin-input.json").write_text(json.dumps(config_test.PINNED))
        self.evaluated = []

    def scratch(self):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory, True)
        return directory

    def args(self, **over):
        values = dict(tasks=["mar12", "peb21"], repeats=1, tags=["coding"], trial_deadline=600.0, poll=30.0, grace=0.0, ledger=str(self.dir / "ledger.jsonl"),
                      config=str(self.dir / "config.json"), config_input=str(self.dir / "pin-input.json"),
                      changes={repo: "change-of-" + repo for repo in SANDBOXES.values()})
        values.update(over)
        return argparse.Namespace(**values)

    def evaluate(self, manifest):
        self.evaluated.append(manifest)
        return {"verdict": "success", "reason": "ok"}

    def go(self, platform, **over):
        clock = Clock()
        return baseline.run(self.args(**over), platform, TEXTS, SET, SANDBOXES, self.evaluate, clock, clock.sleep)

    # ---- the managed controller refuses a task with no repository change trace (seen on the stand, 2026-11-13)

    def test_every_task_is_created_with_the_change_of_its_sandbox(self):
        platform = FakePlatform()
        self.assertEqual(self.go(platform), baseline.EXIT_OK)
        self.assertEqual(sorted(platform.changes_seen), sorted((SANDBOXES[c], "change-of-" + SANDBOXES[c]) for c in ("mar12", "peb21")))

    def test_a_sandbox_without_a_change_stops_the_run_before_anything_is_created(self):
        platform = FakePlatform()
        self.assertEqual(self.go(platform, changes={}), baseline.EXIT_BAD_INPUT)
        self.assertEqual(platform.created, 0)

    def test_a_cancelled_task_with_the_marker_is_not_reused(self):
        class Listing(baseline.Platform):
            def get(self, path):
                return [{"id": "dead", "title": "[dbm-x] t", "status": "cancelled"}, {"id": "live", "title": "[dbm-x] t", "status": "open"}]
        self.assertEqual(Listing("http://unused", "x").find_task(REPO, "[dbm-x]"), "live")
        class OnlyCancelled(baseline.Platform):
            def get(self, path):
                return [{"id": "dead", "title": "[dbm-x] t", "status": "cancelled"}]
        self.assertIsNone(OnlyCancelled("http://unused", "x").find_task(REPO, "[dbm-x]"))

    def test_a_task_is_created_over_mcp_with_its_change_and_one_session(self):
        sent = []

        class Mcp(baseline.Platform):
            def mcp_post(self, body, session):
                sent.append((body.get("method"), body.get("params"), session))
                if body["method"] == "initialize":
                    return "sess-1", {"result": {}}
                if body["method"] == "tools/call":
                    return session, {"result": {"content": [{"type": "text", "text": json.dumps({"id": f"task-{len(sent)}"})}]}}
                return session, None

        platform = Mcp("http://unused", "x")
        first = platform.create_task(REPO, "t1", "d1", ["coding"], "change-1")
        second = platform.create_task(REPO, "t2", "d2", ["coding"], "change-1")
        self.assertEqual([m for m, _, _ in sent], ["initialize", "notifications/initialized", "tools/call", "tools/call"])
        arguments = sent[2][1]["arguments"]
        self.assertEqual((sent[2][1]["name"], arguments["repo_id"], arguments["repository_change_id"], arguments["skill_tags"], arguments["title"]),
                         ("create_task", REPO, "change-1", ["coding"], "t1"))
        self.assertEqual([s for _, _, s in sent[2:]], ["sess-1", "sess-1"])
        self.assertNotEqual(first, second)

    def test_an_mcp_error_is_not_a_task(self):
        class Mcp(baseline.Platform):
            def mcp_post(self, body, session):
                return "s", {"result": {"isError": True, "content": [{"type": "text", "text": "repository_change_id is not a change in this repository"}]}} if body["method"] == "tools/call" else ("s", {"result": {}})
        with self.assertRaises(RuntimeError) as caught:
            Mcp("http://unused", "x").create_task(REPO, "t", "d", ["coding"], "c")
        self.assertIn("not a change", str(caught.exception))

    def test_the_mcp_request_carries_a_bearer_token_and_reads_the_event_stream_answer(self):
        seen = {}

        class Reply:
            headers = {"mcp-session-id": "s-9"}
            def __enter__(self): return self
            def __exit__(self, *exc): return False
            def read(self): return b'data: \n\nid: 0\n\ndata: {"jsonrpc":"2.0","id":2,"result":{"ok":true}}\n\n'

        def urlopen(request, timeout, context):
            seen.update(request.header_items())
            return Reply()

        original = baseline.urllib.request.urlopen
        baseline.urllib.request.urlopen = urlopen
        try:
            session, answer = baseline.Platform("http://unused", "tok").mcp_post({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}, None)
        finally:
            baseline.urllib.request.urlopen = original
        self.assertEqual((seen["Authorization"], session, answer["result"]), ("Bearer tok", "s-9", {"ok": True}))

    def test_a_retry_scheduled_just_after_a_failure_is_waited_for(self):
        """Seen live: run_finished at :32, retry_scheduled four seconds later; a chain settled at the first poll cut the retry off."""
        finished = {"seq": 1, "kind": "run_finished", "run_id": "r1"}
        scripted = [([finished], [{"id": "r1", "status": "failed", "created_at": "1"}]),
                    ([finished, {"seq": 2, "kind": "retry_scheduled", "run_id": "r2"}], [{"id": "r1", "status": "failed", "created_at": "1"}, {"id": "r2", "status": "running", "created_at": "2"}]),
                    ([finished, {"seq": 2, "kind": "retry_scheduled", "run_id": "r2"}, {"seq": 3, "kind": "run_finished", "run_id": "r2"}], [{"id": "r1", "status": "failed", "created_at": "1"}, {"id": "r2", "status": "completed", "created_at": "2"}])]

        class Scripted(baseline.Platform):
            polls = 0
            def attempts(self, repo, task_id):
                history, runs = scripted[min(self.polls, len(scripted) - 1)]
                self.polls += 1
                return history, runs, runs
            def pod_digest(self, run_id):
                return "d"

        platform, clock = Scripted("http://unused", "x"), Clock()
        done = baseline.await_chain(platform, str(self.dir / "l.jsonl"), "s|1", REPO, "t", 10000.0, 30.0, clock, clock.sleep, grace=60.0)
        self.assertTrue(done)
        self.assertEqual(platform.polls >= 5, True, platform.polls)  # r2 had to be seen settled and stay so for the grace, not r1 at the first poll

    def test_a_chain_waiting_for_a_person_is_recorded_no_terminal_after_the_grace_not_the_trial_deadline(self):
        """Seen live 2026-11-18: the last run was waiting_human, nobody answers in a baseline, the runner waited out the whole trial deadline."""
        runs = [{"id": "r1", "status": "failed", "created_at": "1"}, {"id": "r2", "status": "waiting_human", "created_at": "2"}]

        class Waiting(baseline.Platform):
            polls = 0
            def attempts(self, repo, task_id):
                self.polls += 1
                return [{"seq": 1, "kind": "run_finished", "run_id": "r1"}], runs, runs
            def pod_digest(self, run_id):
                return "d"

        platform, clock = Waiting("http://unused", "x"), Clock()
        done = baseline.await_chain(platform, str(self.dir / "l.jsonl"), "s|1", REPO, "t", 100000.0, 30.0, clock, clock.sleep, grace=60.0)
        self.assertFalse(done)
        self.assertLess(platform.polls, 10, "it must not wait for the trial deadline")

    # ---- slots, markers, settling

    def test_the_slots_put_the_repeat_outermost(self):
        self.assertEqual(baseline.slots_of(["a", "b"], 2), ["a|1", "b|1", "a|2", "b|2"])

    def test_a_marker_is_stable_per_slot_and_differs_between_slots(self):
        self.assertEqual(baseline.marker_of("a|1"), baseline.marker_of("a|1"))
        self.assertNotEqual(baseline.marker_of("a|1"), baseline.marker_of("a|2"))

    def test_a_marker_prefix_keeps_one_slot_apart_for_two_arms(self):
        self.assertNotEqual(baseline.marker_of("a|1", "dbm-c"), baseline.marker_of("a|1", "dbm-l"))
        self.assertEqual(baseline.marker_of("a|1", "dbm-c"), baseline.marker_of("a|1", "dbm-c"))
        self.assertTrue(baseline.marker_of("a|1", "dbm-c").startswith("[dbm-c-"))

    def test_the_recorded_chain_is_settled_and_a_retry_scheduled_after_its_last_run_is_not(self):
        history, main, _ = FakePlatform().attempts(REPO, TASK)
        self.assertEqual([run["id"] for run in main], [FIRST, SECOND, THIRD])
        self.assertTrue(baseline.settled(history, main[-1]))
        later = history + [{"seq": 9999, "kind": "retry_scheduled", "run_id": None, "data": {}}]
        self.assertFalse(baseline.settled(later, main[-1]), "a retry is on the way: the chain is not over")
        running = dict(main[-1], status="running")
        self.assertFalse(baseline.settled(history, running))

    def test_the_result_is_read_from_the_summary_the_platform_wrote_and_nothing_is_guessed(self):
        self.assertEqual(baseline.result_of({"summary": PUBLISHED}), ("a" * 40, f"agent/managed/{THIRD}"))
        self.assertEqual(baseline.result_of({"summary": "test_not_red: the write_test stage named no evidence test"}), (None, None))
        self.assertEqual(baseline.result_of({"summary": None}), (None, None))

    # ---- the run

    def test_a_run_pins_the_configuration_creates_one_titled_task_per_slot_and_snapshots_each_started_run_once(self):
        platform = FakePlatform(completed_and_published)
        self.assertEqual(self.go(platform), baseline.EXIT_OK)
        self.assertEqual(json.loads((self.dir / "config.json").read_text()), config_test.PINNED)
        self.assertEqual(platform.created, 2)
        self.assertTrue(all(title.startswith("[dbm-") for title in platform.tasks), platform.tasks)
        digested = [e["run"] for e in baseline.read_ledger(self.args().ledger) if e["event"] == "digest"]
        self.assertNotIn(NEVER, digested, "a run that never started has no pod")
        self.assertEqual(sorted(set(digested)), sorted([FIRST, SECOND, THIRD]))
        self.assertEqual(len(platform.digest_calls), 6, "each started run is read once per trial, not once per poll")
        self.assertEqual(len(digested), 6, "three started runs, once per trial, two trials")

    def test_the_evaluator_is_asked_about_the_last_attempt_of_a_completed_chain_only(self):
        self.go(FakePlatform(completed_and_published))
        self.assertEqual(len(self.evaluated), 2)
        self.assertEqual((self.evaluated[0]["run_id"], self.evaluated[0]["result_sha"], self.evaluated[0]["task"]), (THIRD, "a" * 40, "mar12"))
        self.evaluated.clear()
        baseline_dir = self.scratch()
        self.go(FakePlatform(), ledger=str(baseline_dir / "ledger.jsonl"), config=str(baseline_dir / "config.json"))
        self.assertEqual(self.evaluated, [], "the recorded chain ends failed: nothing to evaluate")

    def test_a_second_invocation_continues_without_a_second_task_or_a_second_evaluation(self):
        platform = FakePlatform(completed_and_published)
        self.go(platform)
        self.evaluated.clear()
        self.assertEqual(self.go(platform), baseline.EXIT_OK)
        self.assertEqual((platform.created, self.evaluated), (2, []))

    def test_a_task_created_by_a_process_that_died_before_the_ledger_write_is_found_by_its_marker(self):
        platform = FakePlatform(completed_and_published)
        platform.tasks[f"{baseline.marker_of('mar12|1')} title of mar12"] = TASK  # the platform has it, the ledger does not
        self.go(platform)
        self.assertEqual(platform.created, 1, "only peb21's task is new")

    def test_the_task_of_a_slot_comes_from_the_ledger_even_if_the_platform_list_no_longer_shows_it(self):
        platform = FakePlatform(completed_and_published)
        self.go(platform, tasks=["mar12"])
        ledger = self.args().ledger
        kept = [e for e in baseline.read_ledger(ledger) if e["event"] != "final"]
        Path(ledger).write_text("".join(json.dumps(e) + "\n" for e in kept))  # the process died before the final event
        platform.tasks.clear()
        self.go(platform, tasks=["mar12"])
        self.assertEqual(platform.created, 1, "the ledger knows the task; the list is not asked first")

    def test_a_pod_digest_is_taken_once_per_run_however_many_times_the_chain_is_polled(self):
        class Slow(FakePlatform):
            polls = 0

            def attempts(self, repo, task_id):
                Slow.polls += 1
                if Slow.polls < 4:
                    self.served = chain_test.recorded(still_running)
                else:
                    self.served = chain_test.recorded(completed_and_published)
                return super().attempts(repo, task_id)
        platform = Slow(completed_and_published)
        self.go(platform, tasks=["mar12"], poll=1.0)
        self.assertGreaterEqual(Slow.polls, 4)
        self.assertEqual(sorted(platform.digest_calls), sorted({FIRST, SECOND, THIRD}), "each started run once, across all polls")

    def test_a_completed_chain_that_published_nothing_is_not_handed_to_the_evaluator(self):
        self.go(FakePlatform(completed_without_publishing), tasks=["mar12"])
        self.assertEqual(self.evaluated, [])
        final = [e for e in baseline.read_ledger(self.args().ledger) if e["event"] == "final"][0]
        self.assertEqual((final["terminal"], final["verdict"]), (True, None))

    def test_a_chain_that_does_not_settle_by_the_deadline_is_recorded_without_terminal_and_the_run_goes_on(self):
        platform = FakePlatform(still_running)
        self.assertEqual(self.go(platform), baseline.EXIT_OK)
        finals = [e for e in baseline.read_ledger(self.args().ledger) if e["event"] == "final"]
        self.assertEqual([(e["terminal"], e["verdict"]) for e in finals], [(False, None), (False, None)])
        self.assertEqual(self.evaluated, [])

    def test_the_configuration_cannot_change_between_two_invocations_of_one_run(self):
        self.go(FakePlatform(completed_and_published))
        (self.dir / "pin-input.json").write_text(json.dumps({**config_test.PINNED, "profile_version": 68}))
        with self.assertRaises(config.ConfigError):
            self.go(FakePlatform(completed_and_published))

    def test_a_task_without_a_sandbox_creates_nothing_and_pins_nothing(self):
        platform = FakePlatform(completed_and_published)
        clock = Clock()
        code = baseline.run(self.args(tasks=["mar12", "zzz"]), platform, TEXTS, SET, SANDBOXES, self.evaluate, clock, clock.sleep)
        self.assertEqual((code, platform.created, (self.dir / "config.json").exists()), (baseline.EXIT_BAD_INPUT, 0, False))

    # ---- stops

    def test_the_first_six_trials_above_200_credit_stop_the_run_with_the_reason(self):
        platform = FakePlatform(completed_and_published)
        with mock.patch.object(baseline, "credit_of", return_value=40.0):
            code = self.go(platform, tasks=["mar12", "peb21", "mar31"], repeats=3)
        self.assertEqual(code, baseline.EXIT_STOPPED)
        self.assertEqual(sum(1 for e in baseline.read_ledger(self.args().ledger) if e["event"] == "final"), 6)

    def test_the_first_six_trials_at_exactly_200_credit_do_not_stop_the_run(self):
        with mock.patch.object(baseline, "credit_of", return_value=200.0 / 6):
            code = self.go(FakePlatform(completed_and_published), tasks=["mar12", "peb21", "mar31"], repeats=3)
        self.assertEqual(code, baseline.EXIT_OK)

    def test_a_run_above_600_credit_stops_even_after_a_cheap_start(self):
        with mock.patch.object(baseline, "credit_of", return_value=30.0):
            code = self.go(FakePlatform(completed_and_published), tasks=["mar12", "peb21", "mar31", "mro12"], repeats=6)
        self.assertEqual(code, baseline.EXIT_STOPPED)
        self.assertEqual(sum(1 for e in baseline.read_ledger(self.args().ledger) if e["event"] == "final"), 21, "21 x 30 = 630 > 600, 20 x 30 = 600 is not")

    # ---- the report

    def test_the_report_counts_from_the_platform_and_a_success_verdict_in_the_ledger_cannot_accept_a_failed_chain(self):
        platform = FakePlatform()  # the recorded chain ends failed
        self.go(platform)
        baseline.append(self.args().ledger, {"slot": "mar12|1", "event": "final", "task_id": TASK, "terminal": True, "verdict": {"verdict": "success"}})
        result = baseline.report(platform, self.args().ledger, SET, SANDBOXES, config_test.PINNED)
        self.assertEqual(result["overall"]["accepted"], 0)
        reasons = {v["reason"] for v in result["overall"]["trial_verdicts"]}
        self.assertEqual(reasons, {"последняя попытка failed"})

    def test_the_evaluators_fail_or_error_verdict_keeps_a_completed_chain_from_being_accepted(self):
        for verdict, expected in (({"verdict": "success"}, 1), ({"verdict": "fail"}, 0), ({"verdict": "error"}, 0), (None, 0)):
            directory = self.scratch()
            ledger = str(directory / "ledger.jsonl")
            platform = FakePlatform(completed_and_published)
            baseline.append(ledger, {"slot": "mar12|1", "event": "final", "task_id": TASK, "terminal": True, "verdict": verdict})
            result = baseline.report(platform, ledger, SET, SANDBOXES, config_test.PINNED)
            self.assertEqual(result["overall"]["accepted"], expected, verdict)

    def test_the_report_marks_a_run_mixed_when_a_digest_taken_during_the_run_is_not_the_pinned_one(self):
        platform = FakePlatform(digests={THIRD: "localhost/enterprise-git-platform/managed-agent-worker@sha256:" + "ff" * 32})
        self.go(platform)
        result = baseline.report(platform, self.args().ledger, SET, SANDBOXES, config_test.PINNED)
        self.assertTrue(result["mixed"])
        self.assertEqual({f["field"] for f in result["findings"]}, {"worker_image_digest"})


if __name__ == "__main__":
    unittest.main()
