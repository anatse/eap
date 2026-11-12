"""Mutants of scenario-evidence-contract 1.2, each applied in place to the real source, its test run, the file restored.
Run from the repository root: python3 -u openspec/changes/scenario-evidence-contract/evidence/1.2-mutants.py
(TMPDIR and CARGO_TARGET_DIR off /tmp). The server tests need the shared ephemeral test database (read-only use)."""
import os, shutil, signal, subprocess
BIND = "crates/spec/src/evidence_binding.rs"
LINE = "crates/spec/src/task_line.rs"
ADOPT = "crates/agentgw/src/adoption.rs"
META = "crates/metadata/src/agent_task.rs"
SPEC_TEST = ["cargo", "test", "--locked", "-p", "spec", "--test", "evidence_binding", "--test", "task_line", "--", "--skip", "every_real_line_with_a_dependency_clause_yields_dependencies"]  # that test is red on master, not mine
META_TEST = ["cargo", "test", "--locked", "-p", "metadata", "-p", "agentgw", "--lib", "an_evidence_binding"]
SERVER_TEST = ["cargo", "test", "--locked", "-p", "server", "--bin", "server", "adoption_binds"]
MUTANTS = [
 ("adopt fails entirely on an unresolved binding", ADOPT,
  "    let tasks = if updates.is_empty() {",
  "    if updates.iter().any(|update| update.blocking) {\n        return Err(Error::Conflict(\"evidence unresolved\".to_owned()));\n    }\n    let tasks = if updates.is_empty() {", SERVER_TEST),
 ("the binding is not stored", META, ".bind(&update.binding)", ".bind(None::<serde_json::Value>)", META_TEST),
 ("a blocking binding never blocks", META, "            let query = if update.blocking {", "            let query = if false {", META_TEST),
 ("a lifted binding never lifts", META, "AND status = 'blocked' AND blocked_reason = 'evidence_unresolved'\"", "AND status = 'blocked' AND blocked_reason = 'never'\"", META_TEST),
 ("work under way is blocked too", META, "AND (status = 'open' OR (status = 'blocked' AND blocked_reason = 'dependencies'))", "AND status <> 'done'", META_TEST),
 ("a task blocked by its dependency is lifted to open", META, "status = CASE WHEN {unblocked} THEN 'open' ELSE 'blocked' END, \\\n                            blocked_reason = CASE WHEN {unblocked} THEN NULL ELSE 'dependencies' END",
  "status = 'open', blocked_reason = NULL", META_TEST),
 ("trap: the accepted spec is not consulted", BIND, ".filter(|(requirement, _)| !in_delta.contains(requirement_id_of(&requirement.id))),", ".filter(|_| false),", SPEC_TEST),
 ("trap: the delta no longer shadows the accepted requirement", BIND, ".filter(|(requirement, _)| !in_delta.contains(requirement_id_of(&requirement.id))),", ".filter(|_| true),", SPEC_TEST),
 ("a malformed scenario field falls through to implicit binding", BIND, "} else if fields.scenario_error.is_none() {", "} else {", SPEC_TEST),
 ("the scenario segment is not recognised", LINE, "lower_starts(segment, \"сценарий:\")", "lower_starts(segment, \"сценарий;\")", SPEC_TEST),
 ("adoption does not read the accepted specs", ADOPT, "let accepted = read_capabilities(source, source_repo_id, &pin_oid, \"openspec/specs\").await;", "let accepted: Vec<spec::Capability> = Vec::new();", SERVER_TEST),
 ("adoption does not read .platform/tasks.yaml", ADOPT, "let task_graph = read(\".platform/tasks.yaml\".to_owned()).await;", "let task_graph: Option<Vec<u8>> = None;", SERVER_TEST),
 ("adoption does not read the delta specs", ADOPT, "let delta = read_capabilities(source, source_repo_id, &pin_oid, &format!(\"openspec/changes/{slug}/specs\")).await;", "let delta: Vec<spec::Capability> = Vec::new();", SERVER_TEST),
]
def run(cmd):
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
    try:
        out, _ = p.communicate(timeout=1500)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL); return "timeout", "timeout"
    lines = [l for l in out.splitlines() if l.startswith(("test result", "test ", "error")) and ("FAILED" in l or "test result" in l or l.startswith("error"))]
    return p.returncode, "; ".join(lines[-4:])
for cmd in (SPEC_TEST, META_TEST, SERVER_TEST):
    code, tail = run(cmd); print(f"baseline {cmd[4:6]}: exit={code} {tail}", flush=True)
reds = 0
for i, (label, path, old, new, cmd) in enumerate(MUTANTS, 1):
    backup = path + ".mutant-backup"; shutil.copy2(path, backup)
    try:
        src = open(path).read(); assert src.count(old) == 1, f"pattern not unique ({src.count(old)}): {label}"
        open(path, "w").write(src.replace(old, new)); code, tail = run(cmd)
    finally:
        shutil.copy2(backup, path); os.remove(backup)
    red = code != 0; reds += red
    print(f"M{i} {label}: exit={code} {'RED' if red else 'SURVIVED'} -- {tail}", flush=True)
dirty = subprocess.run(["git", "diff", "--quiet", "HEAD", "--", BIND, LINE]).returncode
print(f"summary: {reds}/{len(MUTANTS)} red", flush=True)
