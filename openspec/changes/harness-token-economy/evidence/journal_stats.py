"""Per-run token anatomy from a saved get_agent_run_journal page.

Usage: python3 -I journal_stats.py <journal.json> [<journal.json> ...]

For every run: rounds, billed prompt tokens, tool share of the last request,
file reads (requested vs delivered ranges, overlap with earlier deliveries),
and a counterfactual: billed prompt tokens if successful read-only tool results
older than K tool rounds were replaced by a ~300-char pointer (what
mask_completed_read_only_outputs does, with the threshold at zero).
"""
import json
import sys

READ_ONLY = ("get_file_content", "search_code", "get_repo_tree", "search_commits", "semantic_search",
             "get_requirement", "list_capabilities", "read_file", "list_files", "search_files",
             "find_code_references", "get_working_agreement")
POINTER_CHARS = 300


def chars(message):
    content = message.get("content") or ""
    if not isinstance(content, str):
        content = json.dumps(content, ensure_ascii=False)
    calls = message.get("tool_calls") or []
    return len(content) + (len(json.dumps(calls, ensure_ascii=False)) if calls else 0)


def masked_chars(messages, keep_rounds):
    """Characters of the request after masking read-only tool results outside the newest keep_rounds tool rounds."""
    names, recent, seen = {}, set(), 0
    for m in messages:
        for c in m.get("tool_calls") or []:
            names[c["id"]] = c["function"]["name"]
    for m in reversed(messages):
        if m.get("role") == "assistant" and m.get("tool_calls"):
            seen += 1
            if seen > keep_rounds:
                break
            recent.update(c["id"] for c in m["tool_calls"])
    total = 0
    for m in messages:
        n = chars(m)
        if m.get("role") == "tool" and m.get("tool_call_id") not in recent:
            name = names.get(m.get("tool_call_id"), "")
            content = m.get("content") or ""
            if any(k in name for k in READ_ONLY) and '"error"' not in content[:20]:
                n = min(n, POINTER_CHARS)
        total += n
    return total


def analyse(path):
    data = json.load(open(path))
    entries = data["entries"]
    reqs = [e for e in entries if e["kind"] == "model_request"]
    resps = [e for e in entries if e["kind"] == "model_response"]
    usage = [((e["body"].get("usage") or {}).get("prompt_tokens")) for e in resps]
    billed = sum(u or 0 for u in usage)
    print(f"== {path.rsplit('/', 1)[-1]}  rounds={len(reqs)}  billed_prompt={billed}  next_after_seq={data.get('next_after_seq')}")
    origins = {}
    for e in reqs:
        origins[e["body"].get("origin")] = origins.get(e["body"].get("origin"), 0) + 1
    print("   origins", origins)
    last = reqs[-1]["body"]["messages"]
    total = sum(chars(m) for m in last)
    tool = sum(chars(m) for m in last if m.get("role") == "tool")
    print(f"   last request chars={total} tool={tool} ({100 * tool // max(total, 1)}%)  est_tokens={reqs[-1]['body'].get('request_measurements', {}).get('estimated_input_tokens')}  billed={usage[-1]}")
    est = sum((e["body"].get("request_measurements") or {}).get("estimated_input_tokens") or 0 for e in reqs)
    print(f"   gateway estimate sum={est}  billed sum={billed}  ratio={est / max(billed, 1):.2f}")

    # File reads: requested vs delivered, overlap with what was already delivered for the same path.
    delivered = {}
    calls = {}
    for m in last:
        for c in m.get("tool_calls") or []:
            calls[c["id"]] = c["function"]
    overlap_lines = 0
    reads = 0
    for m in last:
        if m.get("role") != "tool" or not (m.get("content") or "").startswith('{"content"'):
            continue
        try:
            body = json.loads(m["content"])
        except ValueError:
            continue
        reads += 1
        path_ = body.get("path")
        lo, hi = body.get("start_line") or 1, body.get("end_line") or 0
        got = set(range(lo, hi + 1))
        overlap_lines += len(got & delivered.get(path_, set()))
        delivered.setdefault(path_, set()).update(got)
    paged = {p: len(v) for p, v in delivered.items()}
    print(f"   file reads={reads}  overlapping delivered lines={overlap_lines}  lines per path={paged}")

    # Counterfactual masking.
    for keep in (2, 4):
        sim = 0.0
        for req, u in zip(reqs, usage):
            msgs = req["body"]["messages"]
            actual = sum(chars(m) for m in msgs)
            if u:
                sim += u * masked_chars(msgs, keep) / max(actual, 1)
        print(f"   mask read-only older than {keep} tool rounds: billed {billed} -> ~{int(sim)} ({100 - 100 * sim / max(billed, 1):.0f}% less)")

    # Repeated identical calls.
    seen, repeats = {}, 0
    for e in entries:
        if e["kind"] == "tool_call":
            key = (e["body"]["name"], json.dumps(e["body"].get("arguments"), sort_keys=True))
            repeats += key in seen
            seen[key] = True
    print(f"   identical repeated tool calls={repeats}")


for p in sys.argv[1:]:
    analyse(p)
