"""Checks the recorded fixture of delivery-benchmark 2.1 against the live stand (the trap of the task: a fixture that does
not match the shape the server answers with). Reads the same task live, runs `chain.read_chain` on the live answers and on
the fixture, and compares (a) the key structure of every recorded answer with the live one, (b) the two readings.

  PAT=... python3 -I openspec/changes/delivery-benchmark/evidence/2.1-live-check.py https://localhost:5173/api
"""
import base64, json, os, ssl, sys, urllib.request
from pathlib import Path
TOOL = Path(__file__).resolve().parents[4] / "scripts/bench/delivery-benchmark"
sys.dont_write_bytecode = True
sys.path.insert(0, str(TOOL))
import chain  # noqa: E402

REPO, TASK = "b55623ed-10b1-414b-8985-3f8da06df039", "3ccbb660-2f5c-4edf-a7c0-f582a778e6f7"
FIXTURE = TOOL / "fixtures/chain-3-failed-attempts"
base, auth, ctx = sys.argv[1].rstrip("/"), "Basic " + base64.b64encode(f"git:{os.environ['PAT']}".encode()).decode(), ssl._create_unverified_context()
index = json.loads((FIXTURE / "index.json").read_text())
live_answers = {}

def live(path):
    with urllib.request.urlopen(urllib.request.Request(base + path, headers={"Authorization": auth}), timeout=120, context=ctx) as response:
        body = json.loads(response.read())
    live_answers[path] = body
    return body

def recorded(path):
    return json.loads((FIXTURE / index[path]).read_text())

def shape(value):
    """Key structure: dict keys recursively; for a list, the union of its items' structures; scalars by JSON type."""
    if isinstance(value, dict):
        return {key: shape(item) for key, item in sorted(value.items())}
    if isinstance(value, list):
        merged = {}
        for item in value:
            merged = merge(merged, shape(item))
        return [merged] if merged else []
    return type(value).__name__ if value is not None else "null"

def merge(a, b):
    if isinstance(a, dict) and isinstance(b, dict):
        return {key: merge(a.get(key), b.get(key)) if key in a and key in b else (a.get(key, b.get(key))) for key in set(a) | set(b)}
    return a if b in ({}, None) or a == b else (b if a in ({}, None) else a)

def keys_of(value, path=""):
    if isinstance(value, dict):
        for key, item in value.items():
            yield from keys_of(item, f"{path}.{key}")
    elif isinstance(value, list):
        for item in value:
            yield from keys_of(item, f"{path}[]")
    else:
        yield path

mismatch = []
for path in index:
    fixture_keys, live_keys = set(keys_of(recorded(path))), set(keys_of(live(path)))
    if fixture_keys != live_keys:
        mismatch.append((path.split("/")[-1], sorted(fixture_keys ^ live_keys)[:5]))
print(f"answers compared: {len(index)}; structure mismatches: {len(mismatch)}")
for item in mismatch:
    print("  ", item)
from_live, from_fixture = chain.read_chain(live, REPO, TASK), chain.read_chain(recorded, REPO, TASK)
same = json.dumps(from_live["chain"] + from_live["extra_runs"], sort_keys=True) == json.dumps(from_fixture["chain"] + from_fixture["extra_runs"], sort_keys=True)
print(f"runs read live == runs read from the fixture: {same}; credit live {from_live['credit']} fixture {from_fixture['credit']}")
