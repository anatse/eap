"""Price, by the endpoint's own `credit`, three openai/codex techniques on saved run journals (HTE 4.3).

Usage: python3 -I codex_counterfactuals.py <journal.json> [<journal.json> ...]

Each file is one complete page of get_agent_run_journal (next_after_seq null). For each run:

- prices: least-squares fit credit ~ miss*a + hit*b + output*c (per 1M tokens) over the run's own model calls;
- rounds whose cache hit share is under 50%, and whether the request parameters (origin, tools, tool_choice) changed;
- plan: the coding-plan request sent with the coding-edit tools instead of none, so it misses only its appended tail;
- truncate: a tool result longer than Codex's limit for a model it does not know (exec output 10 000 bytes, any other
  result 12 000 = 10 000 * 1.2 in history) cut once from the middle when recorded: its first send misses fewer
  tokens and every later send hits fewer. Reported for command output alone and for every result;
- peak: the largest prompt of the run against Codex's auto-compact threshold (90% of a 272 000-token window).

Sizes are those of the tool messages the model got (the request bodies), not of the raw tool_call results:
the worker cuts those before they reach the history. Tokens per character come from the run itself.
"""
import json
import sys

EXEC_LIMIT, OTHER_LIMIT, MARKER = 10_000, 12_000, 120
AUTO_COMPACT = 272_000 * 9 // 10


def usage_of(entry):
    u = entry["body"].get("usage") or {}
    hit = u.get("prompt_cache_hit_tokens")
    if hit is None:
        hit = (u.get("prompt_tokens_details") or {}).get("cached_tokens") or 0
    miss = u.get("prompt_cache_miss_tokens")
    if miss is None:
        miss = (u.get("prompt_tokens") or 0) - hit
    return u.get("prompt_tokens") or 0, hit, miss, u.get("completion_tokens") or 0, u.get("credit") or 0


def solve(a, b):
    a = [row[:] + [v] for row, v in zip(a, b)]
    n = len(a)
    for i in range(n):
        pivot = max(range(i, n), key=lambda r: abs(a[r][i]))
        a[i], a[pivot] = a[pivot], a[i]
        for r in range(n):
            if r != i:
                f = a[r][i] / a[i][i]
                a[r] = [x - f * z for x, z in zip(a[r], a[i])]
    return [a[i][n] / a[i][i] for i in range(n)]


def truncation_saving(reqs, tpc, pm, ph, exec_only):
    names, first_seen = {}, {}
    for k, req in enumerate(reqs):
        for m in req["body"]["messages"]:
            for c in m.get("tool_calls") or []:
                names[c["id"]] = c["function"]["name"]
            if m.get("role") == "tool" and m.get("tool_call_id") not in first_seen:
                first_seen[m["tool_call_id"]] = (k, len(m.get("content") or ""))
    saving, cut, over = 0.0, 0, 0
    for call_id, (k, size) in first_seen.items():
        is_exec = "run_command" in names.get(call_id, "")
        if exec_only and not is_exec:
            continue
        limit = EXEC_LIMIT if is_exec else OTHER_LIMIT
        if size <= limit:
            continue
        excess = (size - limit - MARKER) * tpc
        sends = sum(1 for req in reqs[k:] if any(m.get("tool_call_id") == call_id for m in req["body"]["messages"]))
        saving += excess * pm / 1e6 + excess * ph / 1e6 * (sends - 1)
        cut += 1
        over += size - limit
    return saving, cut, over


totals = {"credit": 0.0, "plan": 0.0, "exec": 0.0, "all": 0.0}
for path in sys.argv[1:]:
    data = json.load(open(path))
    reqs = [e for e in data["entries"] if e["kind"] == "model_request"]
    rows = [usage_of(e) for e in data["entries"] if e["kind"] == "model_response"]
    X = [(m / 1e6, h / 1e6, o / 1e6) for _, h, m, o, _ in rows]
    y = [c for *_, c in rows]
    pm, ph, po = solve([[sum(r[i] * r[j] for r in X) for j in range(3)] for i in range(3)],
                       [sum(r[i] * t for r, t in zip(X, y)) for i in range(3)])
    credit = sum(y)
    tpc = sum(r[0] for r in rows) / max(sum(len(json.dumps(r["body"]["messages"], ensure_ascii=False)) for r in reqs), 1)
    print(f"== {path.rsplit('/', 1)[-1]}: calls={len(rows)} credit={credit:.2f} prices per 1M: miss={pm:.1f} hit={ph:.2f} out={po:.1f}")
    previous = None
    plan = 0.0
    for i, (req, u) in enumerate(zip(reqs, rows)):
        body = req["body"]
        params = (body.get("origin"), len(body.get("tools") or []), json.dumps(body.get("tool_choice")))
        if previous is not None and u[0] and u[1] / u[0] < 0.5:
            changed = "params changed" if params != previous else "same params"
            print(f"   round {req['round']} {params[0]} tools={params[1]}: hit {u[1]}/{u[0]}, credit {u[4]} ({changed})")
        previous = params
        if body.get("origin") == "coding-plan":
            edit = [k for k in range(i) if reqs[k]["body"].get("origin") == "coding-edit"][-1]
            tail = max(u[0] - rows[edit][0] - rows[edit][3], 0)
            plan += u[4] - (tail * pm + (u[0] - tail) * ph + u[3] * po) / 1e6
    exec_saving, exec_cut, exec_over = truncation_saving(reqs, tpc, pm, ph, exec_only=True)
    all_saving, all_cut, all_over = truncation_saving(reqs, tpc, pm, ph, exec_only=False)
    peak = max(r[0] for r in rows)
    print(f"   plan with unchanged tools: -{plan:.2f} ({100 * plan / credit:.0f}%)")
    print(f"   truncate exec output: {exec_cut} results, {exec_over} chars over, -{exec_saving:.2f} ({100 * exec_saving / credit:.1f}%)")
    print(f"   truncate every result: {all_cut} results, {all_over} chars over, -{all_saving:.2f} ({100 * all_saving / credit:.1f}%)")
    print(f"   peak prompt {peak} tokens = {100 * peak / AUTO_COMPACT:.0f}% of the auto-compact threshold {AUTO_COMPACT}")
    for key, value in (("credit", credit), ("plan", plan), ("exec", exec_saving), ("all", all_saving)):
        totals[key] += value
print(f"== all: credit={totals['credit']:.2f} plan -{totals['plan']:.2f} ({100 * totals['plan'] / totals['credit']:.0f}%), "
      f"truncate exec -{totals['exec']:.2f} ({100 * totals['exec'] / totals['credit']:.1f}%), "
      f"truncate every result -{totals['all']:.2f} ({100 * totals['all'] / totals['credit']:.1f}%)")
