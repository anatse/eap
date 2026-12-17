"""Mutants of delivery-benchmark 1.2: each is applied in place to the real file, the declared task
`delivery-benchmark-tool` runs through 1.1-run-declared-task.py, the file is restored. Run from the repository root:
python3 -u openspec/changes/delivery-benchmark/evidence/1.2-mutants.py ."""
import json, os, shutil, signal, subprocess, sys
root = sys.argv[1]
DRIVER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "1.1-run-declared-task.py")
SF = "scripts/bench/delivery-benchmark/setfile.py"
V1 = "scripts/bench/delivery-benchmark/sets/v1.json"
TX = "scripts/bench/delivery-benchmark/sets/v1.task-texts.json"
def text(old, new): return lambda s: (s.replace(old, new) if s.count(old) == 1 else sys.exit(f"pattern not unique: {old[:50]}"))
def data(change):
    def apply(s):
        doc = json.loads(s); change(doc); return json.dumps(doc, ensure_ascii=False, indent=1) + "\n"
    return apply
def task(doc, code): return next(t for t in doc["tasks"] if t["code"] == code)
MUTANTS = [
 ("weak-model results no longer exclude a task", SF, text('return [run for run in task["reference_runs"] if run["model_id"] in weak_models and run.get("human_involved") is not True]', "return []")),
 ("unknown human involvement counts as a human", SF, text('run.get("human_involved") is not True]', 'run.get("human_involved") is False]')),
 ("versions are compared without a check", SF, text('if first["version"] != second["version"]:', "if False:")),
 ("name flags are not recomputed from the task text", SF, text('if actual != task["name_in_text"]:', "if False:")),
 ("a name is found as a substring, not a word", SF, text('return any(re.search(r"(?<![\\w])" + re.escape(token) + r"(?![\\w])", text) for token in tokens)', "return any(token in text for token in tokens)")),
 ("a behaviour task may carry a name flag", SF, text('if task["class"] == "behaviour" and flag is not None:', "if False:")),
 ("an empty weak model list is accepted", SF, text('if not doc["weak_models"]:', "if False:")),
 ("a new-name task may leave the flag unset", SF, text('if task["class"] == "new-name" and not isinstance(flag, bool):', "if False:")),
 ("short commit ids are accepted", SF, text('if not HEX40.match(task["merge"]) or not HEX40.match(task["base"]):', "if False:")),
 ("a task without red tests is accepted", SF, text('if not task["tests"]:', "if False:")),
 ("data: the base of peb21 is another commit", V1, data(lambda d: task(d, "peb21").update(base=task(d, "mar12")["base"]))),
 ("data: a red test of mar41 is dropped", V1, data(lambda d: task(d, "mar41").update(tests=task(d, "mar41")["tests"][:-1]))),
 ("data: the merge of mar12 is another commit", V1, data(lambda d: task(d, "mar12").update(merge=task(d, "peb21")["merge"]))),
 ("data: mar31 is marked as naming its interface", V1, data(lambda d: task(d, "mar31").update(name_in_text=True))),
 ("data: a weak model result is put on mar71", V1, data(lambda d: task(d, "mar71")["reference_runs"].append({"run_id": "x", "harness": "x", "model_id": "deepseek-v4-flash", "human_involved": None}))),
 ("data: the platform text of mar31 is edited and the hash kept", TX, lambda s: s.replace("human recovery command", "human recovery command revision", 1)),
]
def run():
    p = subprocess.Popen([sys.executable, DRIVER, root, "delivery-benchmark-tool"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
    try: out, _ = p.communicate(timeout=120)
    except subprocess.TimeoutExpired: os.killpg(p.pid, signal.SIGKILL); return "timeout", ""
    names = [l.split(" (")[0].replace("FAIL: ", "").replace("ERROR: ", "") for l in out.splitlines() if l.startswith(("FAIL:", "ERROR:"))]
    return p.returncode, ("failed: " + ", ".join(names)) if names else next((l for l in out.splitlines() if l.startswith(("OK", "Ran"))), out[-100:])
os.chdir(root)
code, tail = run(); print(f"baseline: exit={code} {tail}", flush=True)
reds = 0
for i, (label, path, mutate) in enumerate(MUTANTS, 1):
    backup = path + ".mutant-backup"; shutil.copy2(path, backup)
    try:
        original = open(path).read(); mutated = mutate(original); assert mutated != original, label
        open(path, "w").write(mutated); code, tail = run()
    finally:
        shutil.copy2(backup, path); os.remove(backup)
    red = code != 0; reds += red
    print(f"M{i} {label}: exit={code} {'RED' if red else 'SURVIVED'} -- {tail}", flush=True)
code, tail = run(); print(f"after restore: exit={code} {tail}")
print(f"summary: {reds}/{len(MUTANTS)} red", flush=True)
