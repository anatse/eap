"""Mutants of scenario-evidence-contract 2.1, each applied in place to the real source, its test run, the file restored.
Run from the repository root: python3 -u openspec/changes/scenario-evidence-contract/evidence/2.1-mutants.py
(TMPDIR and CARGO_TARGET_DIR off /tmp). The server test uses the shared ephemeral test database (read-only use)."""
import os, shutil, signal, subprocess
RES = "crates/agentgw/src/evidence_command.rs"
CTX = "crates/agentgw/src/gateway/context.rs"
UNIT = ["cargo", "test", "--locked", "-p", "agentgw", "--test", "evidence_command"]
SERVER = ["cargo", "test", "--locked", "-p", "server", "--bin", "server", "the_pack_of_a_path_a"]
MUTANTS = [
 ("trap: the registry is read at the branch head, not at the attempt's base", CTX,
  "match common::Oid::new(anchor_sha.clone()) {", "match self.resolve_ref(anchor_repo_id, \"main\").await.map_err(|_| ()) {", SERVER),
 ("the record is not put into the manifest", CTX, "\"evidence_command\": evidence_command,", "\"evidence_command\": serde_json::Value::Null,", SERVER),
 ("a task naming no file still gets a decision", RES, "    if scope_paths.is_empty() {\n        return EvidenceResolution::NoScope;\n    }\n", "", UNIT),
 ("an uncovered path is dropped", RES, "            uncovered.push(path.clone());\n", "", UNIT),
 ("the covered paths of a repeated command are not collected", RES, "Some(known) => known.covers.push(path.clone()),", "Some(_) => {}", UNIT),
 ("the filter is not carried", RES, "filter: task.filter.clone(),", "filter: None,", UNIT),
 ("the list is not carried", RES, "list: task.list.clone(),", "list: Vec::new(),", UNIT),
 ("the glob is a prefix match", RES, "git::glob::glob_covers_path(glob, path)", "path.starts_with(glob.as_str())", UNIT),
 ("a broken registry reads as no registry", RES, "Err(error) => return EvidenceResolution::InvalidRegistry(error),", "Err(_) => return EvidenceResolution::NoRegistry,", UNIT),
]
def run(cmd):
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
    try:
        out, _ = p.communicate(timeout=1500)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL); return "timeout", "timeout"
    lines = [l for l in out.splitlines() if l.startswith(("test result", "test ", "error")) and ("FAILED" in l or "test result" in l or l.startswith("error"))]
    return p.returncode, "; ".join(lines[-3:])
for cmd in (UNIT, SERVER):
    code, tail = run(cmd); print(f"baseline {cmd[-1]}: exit={code} {tail}", flush=True)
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
print(f"summary: {reds}/{len(MUTANTS)} red", flush=True)
