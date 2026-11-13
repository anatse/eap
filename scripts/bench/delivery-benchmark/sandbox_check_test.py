"""delivery-benchmark 3.1: the sandbox check, tested on a RECORDING of the real REST answers of the stand.

`fixtures/sandbox-main-repo/` was recorded by `record_sandbox_fixture.py` from the platform's own repository: its real head
(`ea2d19e2`, a merge commit, so a sandbox that must be refused) and a real commit that changes only `.platform/` (`ba6ceba5`,
so the commit a sandbox's head must be). A positive case is built the way a sandbox would answer: the recorded repository answer
names `ba6ceba5` as the default branch, and the branch list is cut to the default alone. Every other answer is the recorded one.
"""
import copy
import json
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))

import sandbox_check  # noqa: E402

FIXTURE = Path(__file__).parent / "fixtures" / "sandbox-main-repo"
REPO = "b55623ed-10b1-414b-8985-3f8da06df039"
CONFIG_COMMIT = "ba6ceba5940e8ae348d46c1057d0fc1446993dfd"  # changes only .platform/tasks.yaml
BASE = "000df32dc3b467d4feee19fdd79fe7c4a5978e69"  # its real parent
MERGE_HEAD = "ea2d19e2bdf4b5a45264ce5d2b4a8033ecfc5ad1"  # master's head at recording time: two parents


def recorded(default_branch=CONFIG_COMMIT, only_default_branch=True, edit=None):
    index = json.loads((FIXTURE / "index.json").read_text())

    def get(path):
        body = json.loads((FIXTURE / index[path]).read_text())
        if path == f"/repos/{REPO}":
            body["default_branch"] = default_branch
        if path.endswith("/branches") and only_default_branch:
            body = [{"name": f"refs/heads/{default_branch}", "target": default_branch, "is_default": True, "ahead": 0, "behind": 0}]
        return edit(path, copy.deepcopy(body)) if edit else body
    return get


def expected(get=None):
    return sandbox_check.snapshot_digest(get or recorded(), REPO, CONFIG_COMMIT)


class SandboxCheckTest(unittest.TestCase):
    def test_the_fixture_is_a_recording_of_real_answers(self):
        index = json.loads((FIXTURE / "index.json").read_text())
        self.assertEqual(len(index), 8)
        commits = json.loads((FIXTURE / index[f"/repos/{REPO}/commits?ref={CONFIG_COMMIT}&limit=1"]).read_text())
        self.assertEqual(commits["commits"][0]["parents"], [BASE])

    def test_a_base_plus_one_platform_commit_is_a_sandbox(self):
        result = sandbox_check.check_sandbox(recorded(), REPO, BASE, expected())
        self.assertEqual(result["findings"], [], result)
        self.assertEqual(result["head"], CONFIG_COMMIT)

    def test_a_head_that_is_not_one_commit_over_the_base_is_refused_with_its_parents(self):
        result = sandbox_check.check_sandbox(recorded(), REPO, "f" * 40, expected())
        self.assertEqual(len(result["findings"]), 1)
        self.assertIn(BASE, result["findings"][0])
        self.assertIn("f" * 40, result["findings"][0])

    def test_a_head_with_the_base_among_several_parents_is_refused(self):
        def merge(path, body):
            if path.endswith("&limit=1"):
                body["commits"][0]["parents"] = [BASE, "e" * 40]
            return body
        result = sandbox_check.check_sandbox(recorded(edit=merge), REPO, BASE, expected())
        self.assertTrue(any("родители" in finding for finding in result["findings"]), result)

    def test_a_real_merge_head_is_refused(self):
        get = recorded(default_branch="master", only_default_branch=True)
        result = sandbox_check.check_sandbox(get, REPO, BASE, expected())
        self.assertTrue(any("родители" in finding for finding in result["findings"]), result)

    def test_a_config_commit_that_touches_a_file_outside_platform_names_the_file(self):
        def add_file(path, body):
            if path.endswith(f"/commits/{CONFIG_COMMIT}/diff"):
                body["files"].append({"path": "apps/server/src/lib.rs", "kind": "modified", "hunks": []})
                body["files"].append({"path": ".github/ci.yml", "kind": "added", "hunks": []})
            return body
        result = sandbox_check.check_sandbox(recorded(edit=add_file), REPO, BASE, expected())
        self.assertEqual(len(result["findings"]), 1)
        self.assertIn("apps/server/src/lib.rs", result["findings"][0])
        self.assertIn(".github/ci.yml", result["findings"][0], "a dotted directory that is not .platform/ is outside it")

    def test_a_platform_directory_that_is_not_the_snapshot_is_refused_with_both_digests(self):
        other = sandbox_check.snapshot_digest(recorded(default_branch="master"), REPO, MERGE_HEAD)
        self.assertNotEqual(other, expected(), "the recorded snapshots must differ for this test to mean anything")
        result = sandbox_check.check_sandbox(recorded(), REPO, BASE, other)
        self.assertEqual(len(result["findings"]), 1)
        self.assertIn(other, result["findings"][0])
        self.assertIn(expected(), result["findings"][0])

    def test_a_snapshot_directory_inside_platform_is_part_of_the_digest(self):
        def with_subdirectory(path, body):
            if path.endswith(f"ref={CONFIG_COMMIT}&path=.platform"):
                body.append({"name": "scenarios", "oid": "a" * 40, "is_dir": True, "is_submodule": False})
            return body

        def serve(path):
            if path.endswith("path=.platform/scenarios"):
                return [{"name": "one.yaml", "oid": "b" * 40, "is_dir": False, "is_submodule": False}]
            return recorded(edit=with_subdirectory)(path)
        flat = sandbox_check.tree_entries(recorded(), REPO, CONFIG_COMMIT)
        nested = sandbox_check.tree_entries(serve, REPO, CONFIG_COMMIT)
        self.assertEqual(nested, sorted(flat + [(".platform/scenarios/one.yaml", "b" * 40)]), "a file in a subdirectory of .platform/ was not read")

    def test_a_branch_with_commits_the_default_lacks_is_refused_and_named(self):
        def later_history(path, body):
            if path.endswith("/branches"):
                body.append({"name": "refs/heads/later", "target": "c" * 40, "is_default": False, "ahead": 3, "behind": 0})
            return body
        result = sandbox_check.check_sandbox(recorded(edit=later_history), REPO, BASE, expected())
        self.assertEqual(len(result["findings"]), 1)
        self.assertIn("refs/heads/later", result["findings"][0])

    def test_a_branch_at_or_behind_the_default_is_allowed(self):
        """The real stand's `ab-*` sandboxes carry a second branch `master` on the same base commit (`ahead` 0). Here the recorded branch
        list of the platform repository has `ahead` set to 0 on every branch: nothing a model could not already see."""
        def nothing_ahead(path, body):
            if path.endswith("/branches"):
                for branch in body:
                    branch["ahead"] = 0
            return body
        result = sandbox_check.check_sandbox(recorded(only_default_branch=False, edit=nothing_ahead), REPO, BASE, expected())
        self.assertEqual(result["findings"], [], result)

    def test_a_task_without_a_sandbox_is_a_finding_not_a_skip(self):
        tasks = [{"code": "a", "base": BASE}, {"code": "b", "base": BASE}]
        report = sandbox_check.check_all(recorded(), tasks, {"a": REPO}, {"repo": REPO, "ref": CONFIG_COMMIT})
        self.assertEqual(report["results"]["a"]["findings"], [])
        self.assertEqual(report["results"]["b"]["findings"], ["песочница не задана в sandboxes.json"])
        self.assertEqual(report["snapshot_digest"], expected())

    def test_what_the_check_cannot_see_is_named(self):
        self.assertEqual(len(sandbox_check.not_checked()), 2)


if __name__ == "__main__":
    unittest.main()
