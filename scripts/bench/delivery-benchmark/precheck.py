#!/usr/bin/env python3
"""Discriminativeness precheck for one benchmark set (discriminative-coding-benchmark D2).

A task is not fit for a paired coding benchmark when its fail-to-pass test needs an implementation symbol that
only the reference solution introduces and the task text never names: a behaviourally correct result then fails
to compile, and the pair measures name matching instead of the mechanism. This script reports every such symbol.

    precheck.py --set sets/v1.json --texts sets/v1.task-texts.json --repo <path to the source checkout>

`--repo` is the repository that holds the reference merges (the samples' `merge` commits), normally the dogfood
checkout. For each task it diffs the reference merge against its first parent, collects the functions, types and
constants the merge *adds in non-test files*, and reports those the task's test files use but the task text does
not mention. `--require-clean` exits 2 when any task is coupled, so a runner can refuse the set.

This is a static check, not a substitute for the reference-pass part of the precheck: it cannot see a test that
compiles but asserts the wrong thing. Every excluded task and reason still has to be written down before a pair.
"""
import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

# Words that a test file uses in ordinary Rust and that no reference solution "owns"; they are not evidence of
# coupling even when a changed file happens to define one.
COMMON = set("""new default str is get create build parse here report history main run apply answer call hash name source
other missing real tools push changed blocked created ready invalid pinned provider deployment image registry budget
admin body error reset drop routes scoped member states plan fixture method event intent platform task_status
as_str""".split())

DECLARATION = re.compile(r"\b(?:pub\s+)?(?:async\s+)?fn\s+([a-z_][a-z0-9_]*)|\b(?:pub\s+)?(?:struct|enum|trait|const|static|type)\s+([A-Za-z_][A-Za-z0-9_]*)")


def declared_symbols(body):
    """Every function, type or constant a file declares (both capture groups of DECLARATION)."""
    return {left or right for left, right in DECLARATION.findall(body)}


def uses_symbol(text, name):
    """Whether `text` calls, constructs or paths through `name`: a bare word is not enough to couple a test."""
    return bool(re.search(r"(?:\b" + re.escape(name) + r"\s*\()|(?:::|\.)" + re.escape(name) + r"\b|\b" + re.escape(name) + r"\s*\{", text))


def coupled_symbols(task_text, code_bodies, test_text):
    """Symbols the reference merge introduces, the test uses, and the task text does not name."""
    defined = set()
    for body in code_bodies:
        defined.update(declared_symbols(body))
    return sorted(name for name in defined if len(name) >= 4 and name not in COMMON and name not in task_text and uses_symbol(test_text, name))


def _git(repo, *args):
    return subprocess.run(["git", "-C", repo, *args], capture_output=True, text=True).stdout


def precheck(repo, task, title, description):
    merge = task["merge"]
    base = merge + "^1"
    text = title + "\n" + description
    changed = _git(repo, "diff", "--name-only", base, merge).split()
    code_bodies = []
    for path in changed:
        if not path.endswith(".rs") or "/tests/" in path or path.startswith("apps/server/src/tests"):
            continue
        # Only declarations the merge ADDS matter: a symbol that already existed on the base is not something the
        # test would fail to compile against a result built on that base.
        diff = _git(repo, "diff", "-U0", base, merge, "--", path)
        added = "\n".join(line[1:] for line in diff.splitlines() if line.startswith("+") and not line.startswith("+++"))
        code_bodies.append(added)
    test_text = "\n".join(_git(repo, "show", f"{merge}:{path}") for path in task["test_files"])
    return coupled_symbols(text, code_bodies, test_text)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--set", required=True)
    parser.add_argument("--texts", required=True)
    parser.add_argument("--repo", required=True, help="checkout holding the reference merges")
    parser.add_argument("--require-clean", action="store_true", help="exit 2 when any task is coupled")
    args = parser.parse_args(argv)
    set_doc = json.loads(Path(args.set).read_text())
    texts = json.loads(Path(args.texts).read_text())["tasks"]
    coupled = {}
    for task in set_doc["tasks"]:
        code = task["code"]
        entry = texts.get(code, {})
        found = precheck(args.repo, task, entry.get("title", ""), entry.get("description", ""))
        coupled[code] = found
        print(f"{code}: " + ("clean" if not found else "COUPLED " + ", ".join(found)))
    return 2 if args.require_clean and any(coupled.values()) else 0


if __name__ == "__main__":
    sys.exit(main())
