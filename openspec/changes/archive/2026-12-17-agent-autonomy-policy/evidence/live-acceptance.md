# Live Managed Acceptance — S1–S4 in deployed dogfood

Дата: 2026-12-07. Платные model calls не запускались; run `2df0fb10` не трогался.

## Deployed state

- Dogfood master on disk: `5d7473ecf`; runtime advanced during redeploy to `7e14d9566`
  (concurrent `agent/iam-proxy-recovery` merge).
- Server `/build-info`: `git_sha=7e14d9566`, `built_at=2026-12-07T08:42:21Z`,
  `schema_head=0255` (constant default; migration `0256` applied — DB has
  `autonomy_mode`/`autonomy_mandatory` and 2 changelog rows for 0256).
- Controller/gateway images: `localhost/enterprise-git-platform/{agent-controller,model-gateway}:dev`.
- Web `dist`: rebuilt 2026-12-07 11:31, contains `autonomy_title`; nginx `:5173`.
- Keycloak `:8081` running; PostgreSQL running; MCP/API `:8080` responds.
- Catalog ETag `"821542d7a20835ff49af7e50"`; 9 profiles, 7 deployments,
  7 runtimes, 2 assignments, 1 process.

## Live Browser Acceptance — PASS

Firefox, real nginx/Keycloak/backend, `s4_live_browser.spec.ts` (temporary,
not committed):
- owner login via Keycloak;
- Agent autonomy section present on a disposable e2e repo;
- default `strict_control`, source `deployment`;
- save `standard_engineering_autonomy`, source becomes `repository`;
- refresh keeps Standard/repository;
- “Reset override” returns to Strict/deployment;
- agent-token cannot change the mode (API test, earlier integration).

Result: **1 passed (13.5s)**. Autonomy settings were reset after the test.

## Controlled Managed Acceptance — BLOCKED

A/B scenarios and live negative dispatch checks require a controlled model
endpoint reachable from the managed worker. Current catalog:
- four DeepSeek deployments point to `https://ai.starimg.ru/v1` (external,
  paid, no Owner GO for another run);
- local `qwen2.5-coder:7b-instruct` deployment `b516b2f6...` is `ready:false`
  and has no profile/runtime assignment;
- no deployed fake/deterministic OpenAI-compatible endpoint.

No paid run was started. Minimal proposed experiment (requires Owner GO):
one task in `showcase-session-auth` with Full Pin
`bench-calib-coding@1` + `bench-calib-deepseek-v4-flash@2`, advisor OFF,
`max_attempts=1`, deadline 1800s, token cap 1,000,000, one run, no retries.
This is the existing bench configuration; cost is bounded by the deployment
cap but not a guaranteed exact price.

## Matrix

| Item | Result |
|---|---|
| Deployed state / API / MCP / migration | PASS |
| Firefox owner login + autonomy settings + refresh + reset | PASS |
| Strict ceiling / agent cannot change mode (API/integration) | PASS |
| S4 unit/integration suites and 382 worker regression | PASS (prior evidence) |
| Scenario A Strict managed run (Full Pin, human gate, continuation) | BLOCKED — no controlled endpoint |
| Scenario B Standard managed run (auth/Cargo.lock Draft MR) | BLOCKED — no controlled endpoint |
| Live negative dispatch (config/budget/revoke/scope/protected) | BLOCKED — no controlled endpoint |
| Live managed quality of a real model | NOT TESTED / HOLD |

## Known limitations

- `schema_head` in `/build-info` remains `0255`; migration 0256 is applied but
  the constant default was not bumped (not changed in this stage).
- Browser test used a disposable e2e repo; temporary spec was removed.
- Controlled executor is not a real LLM quality proof.
