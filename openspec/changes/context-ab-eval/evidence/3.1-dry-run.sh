#!/bin/bash
# Dry run of the 3.1 runner on two tasks of the sample with the stub backend: a death in the middle, then the same command again.
# Run it with: bash 3.1-dry-run.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd); D=$(mktemp -d); R="python3 $HERE/3.1-runner.py"
python3 - "$HERE" "$D" <<'PY'
import json, sys
here, d = sys.argv[1:3]
sample = json.load(open(f"{here}/3.1-sample.json"))
sample["tasks"] = [dict(t, sandbox_repo_id=f"sandbox-{t['code']}") for t in sample["tasks"] if t["code"] in ("mar12", "peb21")]
json.dump(sample, open(f"{d}/sample.json", "w"))
json.dump({"arms": {"compiled": {"profile_id": "p-compiled", "profile_version": 1, "skill_tags": ["coding", "ab-c"]},
                    "legacy": {"profile_id": "p-legacy", "profile_version": 1, "skill_tags": ["coding", "ab-l"]}}, "repeats": 3}, open(f"{d}/arms.json", "w"))
PY
C="--sample $D/sample.json --arms $D/arms.json --ledger $D/ledger.jsonl --out $D/out --backend stub --stub-state $D/stub.json"
echo "== 1. first start, the process dies after the platform created its 5th task, before the ledger knew"
$R $C --stub-crash-after-create 5 2>&1 | tail -2; echo "exit=${PIPESTATUS[0]}"
echo "ledger events after the death: $(wc -l < $D/ledger.jsonl)"
echo "== 2. the same command again"
$R $C; echo "exit=$?"
echo "== 3. report"
$R $C --report
echo "== 4. tasks created per slot marker (must all be 1):"
python3 -c "import json;c=json.load(open('$D/stub.json'))['creates'];print(len(c),'tasks,','creates per marker:',sorted(set(c.values())))"
echo "== 5. runs per task and arm:"
python3 - "$D/ledger.jsonl" <<'PY'
import json, sys, collections
n = collections.Counter()
for line in open(sys.argv[1]):
    e = json.loads(line)
    if e["event"] == "finished":
        code, arm, _ = e["slot"].split("|"); n[(code, arm)] += 1
for k in sorted(n): print(k, n[k])
print("manifests for 3.2:", len(list(__import__("pathlib").Path(sys.argv[1]).parent.glob("out/*.manifest.json"))))
PY
