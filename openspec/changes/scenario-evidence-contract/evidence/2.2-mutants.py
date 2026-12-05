"""Mutants of scenario-evidence-contract 2.2, each applied in place to the real worker source, its tests run, the file restored.
Run from the repository root: TMPDIR=/home/tolik/.cache/claude-tmp python3 -u openspec/changes/scenario-evidence-contract/evidence/2.2-mutants.py
CARGO_TARGET_DIR is removed for the run: the fixture packages share a name, and one target dir would mix their builds."""
import os, shutil, signal, subprocess
W = "apps/agent-controller/src/worker.rs"
E = "apps/agent-controller/src/worker_evidence.rs"
TESTS = ["cargo", "test", "--locked", "-p", "agent-controller", "--bin", "agent-worker", "--", "the_test_the_stage_added", "a_stage_that_adds", "every_added", "evidence_tests"]
MUTANTS = [
 ("acceptance by the model's name: the hint replaces the difference", E,
  "    let mut names: Vec<String> = after.difference(before).cloned().collect();",
  "    let mut names: Vec<String> = match hint { Some(h) => vec![h.to_owned()], None => after.difference(before).cloned().collect() };"),
 ("trap: the list only after, every test counts as new", E,
  "    let mut names: Vec<String> = after.difference(before).cloned().collect();",
  "    let mut names: Vec<String> = after.iter().cloned().collect();"),
 ("an empty difference is not a failure", W, "                if found.is_empty() {", "                if false {"),
 ("only the first added test is proven red", W, "        for test in self.evidence_tests.clone() {", "        for test in self.evidence_tests.clone().into_iter().take(1) {"),
 ("a green added test is accepted as red", W, "                verdict => {\n                    return Err(AttemptFailure::new(\n                        \"test_not_red\",\n                        format!(\"test_not_red: the evidence test {} was", "                verdict => {\n                    if matches!(verdict, EvidenceVerdict::Green(_)) { continue; }\n                    return Err(AttemptFailure::new(\n                        \"test_not_red\",\n                        format!(\"test_not_red: the evidence test {} was"),
 ("prove_red does not use the found tests", W, "        if !self.evidence_tests.is_empty() {\n            return self.prove_listed_red().await;", "        if false {\n            return self.prove_listed_red().await;"),
 ("the list before the stage is not taken", W, "        let listed_before = self.list_evidence_tests(\"before\").await?;", "        let listed_before: Option<Vec<(usize, std::collections::BTreeSet<String>)>> = None;"),
]
env = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"}
def run():
    p = subprocess.Popen(TESTS, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True, env=env)
    try:
        out, _ = p.communicate(timeout=1500)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL); return "timeout", "timeout"
    lines = [l for l in out.splitlines() if l.startswith(("test result", "test ", "error")) and ("FAILED" in l or "test result" in l or l.startswith("error"))]
    return p.returncode, "; ".join(lines[-3:])[:300]
code, tail = run(); print(f"baseline: exit={code} {tail}", flush=True)
reds = 0
for i, (label, path, old, new) in enumerate(MUTANTS, 1):
    backup = path + ".mutant-backup"; shutil.copy2(path, backup)
    try:
        src = open(path).read(); assert src.count(old) == 1, f"pattern not unique ({src.count(old)}): {label}"
        open(path, "w").write(src.replace(old, new)); code, tail = run()
    finally:
        shutil.copy2(backup, path); os.remove(backup); os.utime(path)  # cargo must see the restore as newer than the mutant build
    red = code != 0; reds += red
    print(f"M{i} {label}: exit={code} {'RED' if red else 'SURVIVED'} -- {tail}", flush=True)
print(f"summary: {reds}/{len(MUTANTS)} red", flush=True)
