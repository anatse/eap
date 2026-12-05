"""Mutants of delivery-benchmark 2.1, each applied in place to the real scripts/bench/delivery-benchmark/chain.py, the
tool's tests run as the declared task runs them, the file restored. Run from the repository root:
  python3 -u openspec/changes/delivery-benchmark/evidence/2.1-mutants.py"""
import shutil, subprocess
CHAIN = "scripts/bench/delivery-benchmark/chain.py"
TEST = ["python3", "-I", "-m", "unittest", "discover", "-s", "scripts/bench/delivery-benchmark", "-p", "*_test.py"]
MUTANTS = [
 ("the first attempt is taken as the result, not the last", "    last = chain[-1]\n", "    last = chain[0]\n"),
 ("failed attempts are not summed", 'round(sum(run["credit"] for run in every), 6)', 'round(sum(run["credit"] for run in every if run["status"] == "completed"), 6)'),
 ("only the first journal page is read", '        after = body.get("next_after_seq")\n', "        after = None\n"),
 ("runs of a second chain are lost from the credit", "    every = chain + extra\n", "    every = chain\n"),
 ("a never-started run reads a journal and turns unknown", '    if run.get("started_at") is None:\n', "    if False:\n"),
 ("a response without credit does not make the run unknown", "or len(known) != len(credits) or not credits", "or not credits"),
 ("an incomplete journal does not make the run unknown", 'run.get("journal_incomplete") is True or ', ""),
 ("the chain always has a terminal", '    terminal = last["status"] in TERMINAL\n', "    terminal = True\n"),
 ("the chain of the trial is the latest, not the earliest", 'main = min(chains, key=lambda chain: chain[0]["created_at"])', 'main = max(chains, key=lambda chain: chain[0]["created_at"])'),
 ("a forked chain is accepted", '        raise ValueError("the runs of a chain do not form one line by parent_run_id")\n', "        pass\n"),
]
def run():
    p = subprocess.run(TEST, capture_output=True, text=True)
    tail = [l for l in (p.stdout + p.stderr).splitlines() if l.startswith(("FAIL:", "ERROR:", "Ran ", "OK", "FAILED"))]
    return p.returncode, "; ".join(tail[:3] + tail[-1:])
code, tail = run(); print(f"baseline: exit={code} {tail}", flush=True)
reds = 0
for i, (label, old, new) in enumerate(MUTANTS, 1):
    backup = CHAIN + ".mutant-backup"; shutil.copy2(CHAIN, backup)
    try:
        src = open(CHAIN).read(); assert src.count(old) == 1, f"pattern not unique ({src.count(old)}): {label}"
        open(CHAIN, "w").write(src.replace(old, new)); code, tail = run()
    finally:
        shutil.copy2(backup, CHAIN); import os; os.remove(backup)
    red = code != 0; reds += red
    print(f"M{i} {label}: exit={code} {'RED' if red else 'SURVIVED'} -- {tail}", flush=True)
print(f"summary: {reds}/{len(MUTANTS)} red", flush=True)
