"""Replay the coding-plan round of saved coding runs with and without the stage tools (HTE 4.4, REQ-HTE-004).

Usage:
  APP_WORKER_MODEL_URL=<upstream base url> APP_WORKER_MODEL_ID=<model> APP_WORKER_MODEL_API_KEY=<key> \
  [PROMPT_CACHE_MODE=explicit] [PROMPT_CACHE_RETENTION=24h] [PAUSE_SECONDS=8] [PLAN_REPEATS=3] [APP_WORKER_TLS_INSECURE=true] \
    python3 -I plan_replay.py <worker.rs> <out.jsonl> <journal.json> [<journal.json> ...]

Each journal is one complete page of get_agent_run_journal from a run made before task 4.4, when coding-plan was sent with
`tools: []`. For each run, in one session and in this order:

  W   the last coding-edit request before the plan, verbatim (warms the provider's prefix cache as the run did);
  P0  the coding-plan request as the run sent it: the plan messages and no tools (before 4.4);
  P1  the plan messages with the tools and tool_choice of W (after 4.4), PLAN_REPEATS times. Its last message, the plan
      instruction, is PLAN_STAGE_INSTRUCTION read from the given apps/agent-controller/src/worker.rs: 4.4 changed that text to
      ask for no tool call, so the reply is that of the code now on the stand, not of the old instruction in the journal.

The first message of all three carries a salt shared by the run's W, P0 and P1 and new on every execution: the
provider may still remember the requests the run itself sent (a first execution without the salt found P0, sent with no
tools, 98% in the cache, because the run had sent that very request 37 hours before), so only a prefix it has not seen
shows what the tools change. Only the first P1 is priced against P0: a repeat finds its own whole request in the cache.
The repeats show whether the model, offered tools, writes a call instead of a plan. Prices are compared inside one
session (the miss price has changed between days).

The requests go to the upstream endpoint of the deployment, not through the platform gateway: the gateway admits only a grant of a
running run. What the gateway adds to the body is added here: with PROMPT_CACHE_MODE=explicit a `prompt_cache_key` hashed from the
system prefix, tools and tool_choice (and `prompt_cache_retention`), as `apply_prompt_cache` in apps/model-gateway/src/lib.rs does.
The hash input differs from the gateway's (no deployment id), which changes the bucket name, not which requests share a bucket.
The default output cap parameter leaves the body untouched; the runs sent no max_tokens.

The plan check here is a reading of the reply, not the harness's check_plan against the found area: a reply counts as a plan when
its text is a JSON array of objects with exactly the string fields file, symbol and change, and as a call when it carries tool calls.
The key is never printed.
"""
import hashlib
import json
import os
import ssl
import sys
import time
import urllib.error
import urllib.request
import uuid

URL = os.environ["APP_WORKER_MODEL_URL"].rstrip("/") + "/chat/completions"
MODEL = os.environ["APP_WORKER_MODEL_ID"]
KEY = os.environ["APP_WORKER_MODEL_API_KEY"]
CACHE_MODE = os.environ.get("PROMPT_CACHE_MODE", "")
RETENTION = os.environ.get("PROMPT_CACHE_RETENTION", "")
PAUSE = float(os.environ.get("PAUSE_SECONDS", "8"))
REPEATS = int(os.environ.get("PLAN_REPEATS", "3"))
CONTEXT = ssl._create_unverified_context() if os.environ.get("APP_WORKER_TLS_INSECURE") == "true" else None


def body_for(messages, tools, tool_choice):
    body = {"model": MODEL, "messages": messages, "tools": tools, "stream": True, "stream_options": {"include_usage": True}}
    if tool_choice is not None:
        body["tool_choice"] = tool_choice
    if CACHE_MODE == "explicit":
        prefix = messages[: next((i for i, m in enumerate(messages) if m.get("role") not in ("system", "developer")), len(messages))]
        if prefix:
            identity = json.dumps({"model_id": MODEL, "prefix": prefix, "tools": tools, "tool_choice": tool_choice}, sort_keys=True)
            body["prompt_cache_key"] = hashlib.sha256(identity.encode()).hexdigest()
            if RETENTION == "24h":
                body["prompt_cache_retention"] = "24h"
    return body


def send(body):
    data = json.dumps(body, ensure_ascii=False).encode()
    request = urllib.request.Request(URL, data=data, method="POST", headers={
        "Authorization": "Bearer " + KEY, "Content-Type": "application/json", "Accept": "text/event-stream"})
    text, calls, usage = [], [], None
    try:
        with urllib.request.urlopen(request, timeout=600, context=CONTEXT) as response:
            status = response.status
            for raw in response:
                line = raw.decode("utf-8", "replace").strip()
                if not line.startswith("data: ") or line == "data: [DONE]":
                    continue
                frame = json.loads(line[6:])
                usage = frame.get("usage") or usage
                for choice in frame.get("choices") or []:
                    delta = choice.get("delta") or {}
                    text.append(delta.get("content") or "")
                    for call in delta.get("tool_calls") or []:
                        name = (call.get("function") or {}).get("name")
                        if name:
                            calls.append(name)
    except urllib.error.HTTPError as error:
        return {"http": error.code, "error": error.read().decode("utf-8", "replace")[:300], "request_bytes": len(data)}
    return {"http": status, "request_bytes": len(data), "usage": usage, "text": "".join(text), "tool_calls": calls}


def plan_shape(result):
    if result.get("tool_calls"):
        return "tool_call"
    text = (result.get("text") or "").strip()
    if text.startswith("```"):
        text = text.strip("`").removeprefix("json").strip()
    try:
        plan = json.loads(text)
    except ValueError:
        return "not_json"
    ok = isinstance(plan, list) and plan and all(
        isinstance(p, dict) and set(p) == {"file", "symbol", "change"} and all(isinstance(v, str) for v in p.values()) for p in plan)
    return "plan" if ok else "wrong_shape"


def salted(messages, salt):
    """The messages with the salt at the start of the first one, so the whole request is a prefix the provider has not seen."""
    first = dict(messages[0], content=f"[replay {salt}]\n" + (messages[0].get("content") or ""))
    return [first] + messages[1:]


def plan_instruction(worker_rs):
    """PLAN_STAGE_INSTRUCTION as the worker sends it, read from the source rather than retyped here."""
    marker = 'const PLAN_STAGE_INSTRUCTION: &str = '
    line = next(line for line in open(worker_rs) if line.startswith(marker))
    return json.loads(line[len(marker):].rstrip().removesuffix(";"))


def common_prefix(a, b):
    n = 0
    while n < min(len(a), len(b)) and a[n] == b[n]:
        n += 1
    return n


INSTRUCTION = plan_instruction(sys.argv[1])
out = open(sys.argv[2], "a")
for path in sys.argv[3:]:
    entries = json.load(open(path))["entries"]
    requests = [e for e in entries if e["kind"] == "model_request"]
    plan_at = next(i for i, e in enumerate(requests) if e["body"].get("origin") == "coding-plan")
    edit = next(e for e in reversed(requests[:plan_at]) if e["body"].get("origin") == "coding-edit")["body"]
    plan = requests[plan_at]["body"]
    run = os.path.basename(path).split(".")[0]
    old = plan["messages"][-1]
    assert old["role"] == "user" and old["content"].startswith("Before any edit, write the plan"), f"{run}: last plan message is not the plan instruction"
    after = plan["messages"][:-1] + [{"role": "user", "content": INSTRUCTION}]
    shared = common_prefix(edit["messages"], plan["messages"])
    print(f"== {run}: edit messages {len(edit['messages'])}, plan messages {len(plan['messages'])}, shared {shared}, "
          f"edit tools {len(edit.get('tools') or [])}, plan tools {len(plan.get('tools') or [])}, "
          f"instruction changed {old['content'] != INSTRUCTION}", flush=True)
    salt = uuid.uuid4().hex
    edit_messages, plan_messages, after = salted(edit["messages"], salt), salted(plan["messages"], salt), salted(after, salt)
    steps = [("W", edit_messages, edit.get("tools") or [], edit.get("tool_choice")),
             ("P0", plan_messages, plan.get("tools") or [], plan.get("tool_choice"))]
    steps += [(f"P1#{k + 1}", after, edit.get("tools") or [], edit.get("tool_choice")) for k in range(REPEATS)]
    for label, messages, tools, tool_choice in steps:
        result = send(body_for(messages, tools, tool_choice))
        record = {"run": run, "salt": salt, "step": label, "tools": len(tools), "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), **result}
        if label != "W" and "usage" in result:
            record["plan_shape"] = plan_shape(result)
        record["text"] = (result.get("text") or "")[:400]
        out.write(json.dumps(record, ensure_ascii=False) + "\n")
        out.flush()
        u = result.get("usage") or {}
        print(f"   {label:5} http={result['http']} prompt={u.get('prompt_tokens')} hit={u.get('prompt_cache_hit_tokens')} "
              f"miss={u.get('prompt_cache_miss_tokens')} out={u.get('completion_tokens')} credit={u.get('credit')} "
              f"shape={record.get('plan_shape', '-')} calls={result.get('tool_calls')}", flush=True)
        time.sleep(PAUSE)
