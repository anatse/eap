# Historical Agent Runs — measured observations (P0.2a, first wave)

Source: `list_agent_runs(repo_id="b55623ed-10b1-414b-8985-3f8da06df039", limit=200)` via platform MCP.
Collected: 2026-12-05T16:25:30Z. Base EAP commit: `7610c7238` (master).
Raw dump: reproducible by re-calling `list_agent_runs` with the same arguments (see `scripts/bench/p02a_collect.py`).

## Run population (n=200)

| Status | Count | Share |
|---|---|---|
| created | 12 | 6% |
| running | 4 | 2% |
| completed | 27 | 13.5% |
| cancelled | 144 | 72% |
| failed | 13 | 6.5% |

Terminal runs (completed + failed + cancelled) = 184.

## Timing (real observations)

- **Completed runs (n=27):** average duration `created_at → finished_at` = **14,406 s (~4 h 0 m)**; count with both timestamps = 27.
- Observed completed-run durations: 53 s … 49,731 s (~13.8 h). High variance — these are real engineering tasks of different scope; not suitable as a single baseline number without stratification.
- **Failed runs (n=13):** short, ~35–257 s (failed early, before meaningful work).
- **Cancelled runs (n=144):** overwhelmingly outcome `abandoned_created` — the run was created but never started (`started_at` null) and was swept after the abandonment threshold; grant revoked. These are NOT completed executions and carry no usable token/cost/tool data.

Durations are the only historical metric reliably available.

## Model, tokens, cost (self-reporting coverage)

| Field | Runs populated | Share | Notes |
|---|---|---|---|
| `model_id` | sparse (≈ 12 of 200) | ~6% | Values seen: `deepseek-flash` (dominant among agent runs), `gpt-6.2-sol`, `nemotron-3.5-super-vl-free`, `gpt-6.2`, `gpt-6.1-sol`, `gpt-6.1-luna`, `deepseek-v4.1-flash-1017`, `gpt-6.2-astra`; most runs null |
| `input_tokens` / `output_tokens` | 1 of 200 | 0.5% | Single populated run (harness `managed`, id `ab9e762d-…`): 5,352 input / 326 output tokens |
| `reported_cost_micros` | 0 of 200 | 0% | Never populated historically |
| `usage_source` | 0 of 200 | 0% | Never populated |
| `gateway_mode` | 200 of 200 | 100% | All `shadow` |
| `journal_enabled` | 200 of 200 | 100% | Enabled, but… |

## Journals

`get_agent_run_journal` confirmed working (returns `run`, `entries`, `next_after_seq`), but **historical runs have empty `entries`** — tool-call level data (tool duration, retries, arguments/results) is not retrospectively available. Journals only become useful for runs executed going forward with `journal_enabled=true` and a harness that writes rounds.

## Harness distribution

| Harness | Count |
|---|---|
| opencode | 153 |
| codex | 46 |
| managed | 1 |

## Measurement implications for P0.2a first wave

1. **Time-based metrics** (task duration, queue/dispatch latency via `created_at → started_at`) ARE measurable from historical runs — baseline possible.
2. **Cost/tokens** are NOT measurable from history (0 runs with cost, 1 with tokens). Must rely on prospective self-reporting (`input_tokens`/`output_tokens`/`reported_cost_micros` on terminal run transition, REQ-AOBS-003) for new runs. This is a gap → treat resource/cost baseline as **INCONCLUSIVE until prospective runs report usage**.
3. **Model/deployment** is sparsely recorded; the model catalog is empty at this repo (`list_model_catalog` returned no entities) → no registered deployments, no tariffs available. Budget money ceiling must use formula + unknown tariff parameter (see design.md §12).
4. **Tool calls / retries / TTFT / generation duration** require prospective runs with journal enabled + Model Gateway ledger access — not available historically.

## Conclusion

A baseline on **time** is supportable from historical data. A baseline on **cost/tokens/resources** requires prospective instrumented runs and stand access (G6 BLOCKED). This matches the refined Instrumentation Gap Register (design.md §6).
