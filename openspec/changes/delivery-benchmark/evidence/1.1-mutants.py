"""Mutants of 3.1-runner.md applied in place to scripts/bench/delivery-benchmark/runner.py; each run through the
declared .platform/tasks.yaml task. File restored after every mutant (and checked)."""
import os, shutil, signal, subprocess, sys, filecmp
root = sys.argv[1]
NEW = f"{root}/scripts/bench/delivery-benchmark/runner.py"
OLD = f"{root}/openspec/changes/context-ab-eval/evidence/3.1-runner.py"
DRIVER = os.path.join(os.path.dirname(__file__), "1.1-run-declared-task.py")
MUTANTS = [
 ("the ledger does not skip finished slots", 'if last and last["event"] in FINAL:\n            continue', 'if False:\n            continue'),
 ("a task created by the dead process is not adopted", 'task_id = backend.find_task(repo, marker)', 'task_id = None'),
 ("the tool list comparison is off", 'if any(tools[n] != tools[names[0]] for n in names):', 'if False:'),
 ("the task title carries the slot (and with it the arm)", 'return marker, f"{marker} {title}"', 'return marker, f"{marker} {slot} {title}"'),
 ("a dropped run goes into the average", 'if last and last["event"] == "finished":\n                    cell.append(f"{last[\'credit\']}")\n                    finished[arm].append(last["credit"])',
  'if last and last["event"] in ("finished", "dropped"):\n                    cell.append(f"{last.get(\'credit\')}")\n                    finished[arm].append(last.get("credit", 0))'),
 ("the model limit gives no second attempt", 'MAX_ATTEMPTS = 2', 'MAX_ATTEMPTS = 1'),
]
def run_task():
    p = subprocess.Popen([sys.executable, DRIVER, root, "delivery-benchmark-tool"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
    try:
        out, _ = p.communicate(timeout=120)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL); return "timeout", ""
    tail = [l for l in out.splitlines() if l.startswith(("FAILED", "OK", "Ran ", "ERROR:", "FAIL:"))]
    return p.returncode, "; ".join(tail)
def mutate(path, old, new, label):
    backup = path + ".bak"; shutil.copy2(path, backup)
    try:
        src = open(path).read(); assert src.count(old) == 1, f"pattern not unique for {label}"
        open(path, "w").write(src.replace(old, new)); return run_task()
    finally:
        shutil.copy2(backup, path); os.remove(backup)
code, tail = run_task(); print(f"baseline (moved runner.py, unmutated): exit={code} {tail}")
reds = 0
for i, (label, old, new) in enumerate(MUTANTS, 1):
    code, tail = mutate(NEW, old, new, label)
    verdict = "RED" if code not in (0,) else "SURVIVED"; reds += verdict == "RED"
    print(f"M{i} {label}: exit={code} {verdict} -- {tail}")
code, tail = mutate(OLD, MUTANTS[2][1], MUTANTS[2][2], "old copy")
print(f"control: mutant M3 applied to the OLD copy evidence/3.1-runner.py: exit={code} {'unaffected (tests do not read the old copy)' if code == 0 else 'AFFECTED'} -- {tail}")
subprocess.run(["git", "-C", root, "diff", "--quiet", "--", OLD]) .returncode == 0 or sys.exit("old copy left modified")
print(f"summary: {reds}/{len(MUTANTS)} mutants red; files restored: runner.py and old copy match git/backup")
