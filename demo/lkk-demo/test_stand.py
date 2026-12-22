"""Acceptance check for ai-pslc-demo-mvp task 1.1 (REQ-PSDM-001).

Builds two pinned releases from a real separate Git repository, starts the
working application on an isolated instance, installs the broken build with
incomplete configuration, observes its real termination and negative
readiness, then prepares a new show and checks that A answers the application
request with a new show ID while the history is preserved.
"""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import stand  # noqa: E402


def git(repo, *args):
    subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        capture_output=True,
    )


class StandTest(unittest.TestCase):
    def setUp(self):
        self.tempdir = Path(tempfile.mkdtemp(prefix="lkk-demo-test-"))
        self.state_dir = self.tempdir / "stand"
        self.state_dir.mkdir()
        self.state_path = self.state_dir / "state.json"
        self.app_repo = self.tempdir / "lkk-demo-app"
        self.app_repo.mkdir()
        git(self.app_repo, "init", "-q")
        git(self.app_repo, "config", "user.email", "test@example.invalid")
        git(self.app_repo, "config", "user.name", "LKK Demo Test")
        for name in ("app.py", "release.json"):
            shutil.copy(HERE / "release-a" / name, self.app_repo / name)
        git(self.app_repo, "add", ".")
        git(self.app_repo, "commit", "-q", "-m", "release a")
        git(self.app_repo, "tag", "a")
        for name in ("app.py", "release.json"):
            shutil.copy(HERE / "release-b" / name, self.app_repo / name)
        git(self.app_repo, "add", ".")
        git(self.app_repo, "commit", "-q", "-m", "release b")
        git(self.app_repo, "tag", "b")
        self.state = stand.load_state(self.state_path)

    def tearDown(self):
        try:
            for show in self.state.get("shows", []):
                stand.stop_pid(show.get("pid"))
        finally:
            shutil.rmtree(self.tempdir, ignore_errors=True)

    def test_failure_is_real_and_prepare_returns_a_with_new_show_id(self):
        a = stand.build_pinned(self.state, self.state_dir, self.app_repo, "a")
        b = stand.build_pinned(self.state, self.state_dir, self.app_repo, "b")
        self.assertNotEqual(a["commit_sha"], b["commit_sha"], "two pinned releases must come from two commits")
        self.assertNotEqual(a["artifact_digest"], b["artifact_digest"], "two builds must be distinct artifacts")
        self.assertTrue((Path(a["source_dir"]) / "app.py").is_file())
        self.assertTrue((Path(b["source_dir"]) / "app.py").is_file())

        config_path = self.state_dir / "config.json"
        stand.configure(self.state, config_path, {"accounts_owner": "LKK demo"})
        config_digest = hashlib.sha256(config_path.read_bytes()).hexdigest()

        first = stand.prepare(self.state, self.state_dir)
        self.assertEqual(first["status"], "ready")
        self.assertEqual(first["version"], "a")
        self.assertGreaterEqual(first["preparation_duration_ms"], 0)
        account = stand.probe_json(first["port"], "/accounts/demo")
        self.assertTrue(account["ok"])
        self.assertEqual(
            account["body"],
            {
                "account": "demo",
                "owner": "LKK demo",
                "version": "a",
                "uid": first["uid"],
                "build_digest": a["artifact_digest"],
            },
        )

        failure = stand.run_failure(self.state, self.state_dir)
        self.assertTrue(failure["delivery_id"])
        self.assertNotEqual(failure["exit_code"], 0, "release B must terminate when its required field is missing")
        self.assertIn("KeyError: 'accounts_banner'", failure["process_log"])
        self.assertTrue(failure["failure_at"])
        self.assertFalse(failure["readiness"]["ready"], "negative readiness probe must reject release B")
        self.assertEqual(failure["remaining_replica"]["response"]["version"], "a")
        self.assertEqual(failure["remaining_replica"]["response"]["uid"], first["uid"])
        self.assertFalse(
            failure["remaining_replica"]["confirms_b_readiness"],
            "the surviving replica A must not confirm readiness of B",
        )
        self.assertEqual(stand.find_show(self.state, first["show_id"])["status"], "failed")

        second = stand.prepare(self.state, self.state_dir)
        self.assertNotEqual(second["show_id"], first["show_id"], "a new show must get a new ID")
        self.assertNotEqual(second["uid"], first["uid"], "a new show must run a new instance")
        self.assertEqual(second["status"], "ready")
        self.assertEqual(second["version"], "a")
        self.assertGreaterEqual(second["preparation_duration_ms"], 0)
        restored = stand.probe_json(second["port"], "/accounts/demo")
        self.assertTrue(restored["ok"])
        self.assertEqual(restored["body"]["owner"], "LKK demo")
        self.assertEqual(restored["body"]["version"], "a")
        self.assertEqual(restored["body"]["uid"], second["uid"])
        self.assertEqual(restored["body"]["build_digest"], a["artifact_digest"])

        self.assertEqual(len(self.state["shows"]), 2, "preparation must preserve history")
        old = stand.find_show(self.state, first["show_id"])
        self.assertEqual(old["status"], "failed")
        self.assertTrue(old["failure"]["process_log"])
        self.assertEqual(hashlib.sha256(config_path.read_bytes()).hexdigest(), config_digest)
        self.assertEqual(self.state["config"], {"accounts_owner": "LKK demo"})


if __name__ == "__main__":
    unittest.main()
