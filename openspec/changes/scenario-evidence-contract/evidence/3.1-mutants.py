"""Mutants of scenario-evidence-contract 3.1, each applied in place to the real source, its tests run, the file restored.
Run from the repository root: TMPDIR=/home/tolik/.cache/claude-tmp python3 -u openspec/changes/scenario-evidence-contract/evidence/3.1-mutants.py
CARGO_TARGET_DIR is removed (fixture packages of the worker tests share a name). The server test uses the shared ephemeral test
database read-only."""
import os, shutil, signal, subprocess
W = "apps/agent-controller/src/worker.rs"
E = "apps/agent-controller/src/worker_evidence.rs"
R = "crates/agentgw/src/evidence_command.rs"
S = "apps/server/src/managed_job_intents.rs"
WORKER = ["cargo", "test", "--locked", "-p", "agent-controller", "--bin", "agent-worker", "--", "stops_the_attempt_before_the_model", "a_path_no_command", "a_declared_check_waives"]
AGENTGW = ["cargo", "test", "--locked", "-p", "metadata", "-p", "agentgw", "--test", "evidence_command"]
SERVER = ["cargo", "test", "--locked", "-p", "server", "--bin", "server", "--", "an_attempt_stopped_before_the_model"]
MUTANTS = [
 ("trap: the check runs after the first model stage, not before it", W,
  "        if !self.prechecked {\n            self.prechecked = true;\n            self.precheck_evidence().await?;\n        }\n",
  "        if self.prechecked {\n            self.precheck_evidence().await?;\n        }\n        self.prechecked = true;\n", WORKER),
 ("an uncovered path does not stop the attempt", E, 'Some(decision) if decision.state == "uncovered" => return', 'Some(decision) if decision.state == "uncovered" && false => return', WORKER),
 ("the program of the command is not checked", E, "&& !allowed.iter().any(|known| known == program)", "&& false", WORKER),
 ("the tools of the stages are not checked", E, "tool.starts_with(\"mcp__\") && !offered.contains(*tool)", "tool.starts_with(\"mcp__\") && false", WORKER),
 ("a declared check does not waive the path command", W, "is_about_the_path_a_command) && !self.ensure_declared().await?.is_empty() {", "is_about_the_path_a_command) && false {", WORKER),
 ("the summary does not name the paths", E, 'cover {}; add a task for them or change the task\'s scope",\n                paths.join(", ")', 'cover {}; add a task for them or change the task\'s scope",\n                "them"', WORKER),
 ("a registry without paths is uncovered, not legacy", R, "    if !graph.tasks.iter().any(|task| task.task_type == \"test\" && !task.paths.is_empty()) {\n        return EvidenceResolution::NoPaths;\n    }\n", "", AGENTGW),
 ("the server reserves a next attempt after a clarification stop", S, "let failed = run_status == \"failed\" && outcome.as_deref() == Some(\"failed\");", "let failed = run_status == \"failed\" && matches!(outcome.as_deref(), Some(\"failed\") | Some(\"needs_clarification\"));", SERVER),
]
env = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"}
def run(cmd):
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True, env=env)
    try:
        out, _ = p.communicate(timeout=2400)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL); return "timeout", "timeout"
    lines = [l for l in out.splitlines() if l.startswith(("test result", "test ", "error")) and ("FAILED" in l or "test result" in l or l.startswith("error"))]
    return p.returncode, "; ".join(lines[-3:])[:300]
for cmd in (WORKER, AGENTGW, SERVER):
    code, tail = run(cmd); print(f"baseline {cmd[-1]}: exit={code} {tail}", flush=True)
reds = 0
for i, (label, path, old, new, cmd) in enumerate(MUTANTS, 1):
    backup = path + ".mutant-backup"; shutil.copy2(path, backup)
    try:
        src = open(path).read(); assert src.count(old) == 1, f"pattern not unique ({src.count(old)}): {label}"
        open(path, "w").write(src.replace(old, new)); code, tail = run(cmd)
    finally:
        shutil.copy2(backup, path); os.remove(backup); os.utime(path)  # cargo must see the restore as newer than the mutant build
    red = code != 0; reds += red
    print(f"M{i} {label}: exit={code} {'RED' if red else 'SURVIVED'} -- {tail}", flush=True)
print(f"summary: {reds}/{len(MUTANTS)} red", flush=True)
