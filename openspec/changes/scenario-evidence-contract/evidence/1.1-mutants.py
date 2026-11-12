"""Mutants of scenario-evidence-contract 1.1, each applied in place to the real source, its test run, the file restored.
Run from the repository root: python3 -u openspec/changes/scenario-evidence-contract/evidence/1.1-mutants.py
(TMPDIR and CARGO_TARGET_DIR off /tmp)."""
import os, shutil, signal, subprocess, sys
GRAPH = "crates/spec/src/task_graph.rs"
SETTINGS = "apps/agent-controller/src/worker_repo_settings.rs"
SPEC_TEST = ["cargo", "test", "--locked", "-p", "spec", "--test", "task_evidence_fields"]
WORKER_TEST = ["cargo", "test", "--locked", "-p", "agent-controller", "--bin", "agent-worker", "repo_settings::tests"]
MUTANTS = [
 ("unknown task fields ignored again (deny_unknown_fields removed)", GRAPH,
  "#[derive(Debug, Deserialize)]\n#[serde(deny_unknown_fields)]\nstruct TaskRecord {", "#[derive(Debug, Deserialize)]\nstruct TaskRecord {", SPEC_TEST),
 ("filter without {test} accepted", GRAPH,
  "if !filter.argv.iter().any(|argument| argument.contains(TEST_PLACEHOLDER)) {", "if false {", SPEC_TEST),
 ("paths not carried to the task", GRAPH, "            paths: task.paths,\n", "            paths: Vec::new(),\n", SPEC_TEST),
 ("filter not carried to the task", GRAPH, "            filter: task.filter,\n", "            filter: None,\n", SPEC_TEST),
 ("list not carried to the task", GRAPH, "            list: task.list,\n", "            list: Vec::new(),\n", SPEC_TEST),
 ("an unknown name format taken as text", GRAPH, "    /// Free text such as a test title.\n    Text,", "    /// Free text such as a test title.\n    #[serde(alias = \"regex\")]\n    Text,", SPEC_TEST),
 ("no warning for evidence_test_command", SETTINGS, "if self.evidence_test_command.is_some() {", "if false {", WORKER_TEST),
 ("the warning does not point to .platform/tasks.yaml", SETTINGS, "declare the test command in {TASKS_PATH} \\", "declare the test command elsewhere \\", WORKER_TEST),
]
def run(cmd):
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
    try:
        out, _ = p.communicate(timeout=1500)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL); return "timeout", "timeout"
    lines = [l for l in out.splitlines() if l.startswith(("test result", "test ")) and ("FAILED" in l or "test result" in l)]
    return p.returncode, "; ".join(lines[-4:])
for cmd in (SPEC_TEST, WORKER_TEST):
    code, tail = run(cmd); print(f"baseline {' '.join(cmd[-2:])}: exit={code} {tail}", flush=True)
reds = 0
for i, (label, path, old, new, cmd) in enumerate(MUTANTS, 1):
    backup = path + ".mutant-backup"; shutil.copy2(path, backup)
    try:
        src = open(path).read(); assert src.count(old) == 1, f"pattern not unique: {label}"
        open(path, "w").write(src.replace(old, new)); code, tail = run(cmd)
    finally:
        shutil.copy2(backup, path); os.remove(backup)
    red = code != 0; reds += red
    print(f"M{i} {label}: exit={code} {'RED' if red else 'SURVIVED'} -- {tail}", flush=True)
dirty = subprocess.run(["git", "diff", "--quiet", "HEAD", "--", GRAPH, SETTINGS]).returncode
print(f"summary: {reds}/{len(MUTANTS)} red", flush=True)
