# S4 Agent Autonomy Policy — implementation evidence

Основание: [spec](../specs/agent-autonomy-policy/spec.md), [tasks](../tasks.md),
Owner Decision 2026-12-07. Реализация в dogfood, без платных model calls.

## Slice 1.1 — режим и наследование

- миграция `0256`: `autonomy_mode` + `autonomy_mandatory` на organization и repository;
- resolver `crates/metadata/src/agent_autonomy_policy.rs`: Deployment (Strict fallback) → Organization → Repository → Task; `mandatory` Strict — ceiling; task-тег только ужесточает;
- API `GET/PUT/DELETE /repos/{id}/agent-autonomy-policy`, `PUT/DELETE /orgs/{id}/agent-autonomy-policy`; agent-token → 403;
- тест `autonomy_mode_is_inherited_strict_by_default_and_agent_cannot_change_it` (disposable PostgreSQL).

## Slice 2.1/2.2 — enforcement

- `run_policy` читает mode из persisted risk decision (пин на создании Run), применяет stricter из pinned/current resolved; Strict→Standard не расширяет начатый Run, mandatory/task tightening применяется;
- Standard разрешает `propose_file_change`/`create_merge_request` только при полном безопасном наборе facts: нет sensitive path, infrastructure/privileged CI, protected ref, permission change, deletion, out-of-scope paths;
- `RiskFacts`/`risk_class`/policy evaluation не меняются;
- unit `standard_autonomy_allows_preparation_but_not_merge_protected_or_permissions`.

## Slice 3.1 — UI

- существующая `RepoSettingsPage`: Strict/Standard, effective source, mandatory ceiling, allowed actions, human gates, save/reset;
- `web/src/api.ts` типы и вызовы; i18n en/ru;
- `npx tsc -b` PASS; `npm run build` PASS; Chromium `s4_autonomy_settings.spec.ts` PASS (strict default, save Standard, reset visible).

## Slice 3.2 — интеграция

`standard_autonomy_prepares_auth_and_lockfile_as_a_draft_mr_while_strict_gates_them` на реальном
gateway/MCP и disposable PostgreSQL:
- Strict: `src/auth/session.rs` → human gate, no commit;
- Standard: тот же auth-файл + `Cargo.lock` → commit и `is_draft=true` MR через существующий gateway;
- policy evaluation: `verdict=allow`, `risk_class=HIGH` — risk facts сохранены.

## S4-AC map

- 01 Strict: integration strict branch; 02 UI save: Playwright; 03 auth без gate: integration; 04 Cargo.lock: integration; 05 HIGH facts: integration assertion; 06 commit/Draft MR: integration; 07 out-of-scope: unit + path-glob guard; 08 protected/merge: unit + existing merge gate tests; 09 secrets/prod/CI/permissions: sensitive/infrastructure/permission unit + existing gates; 10 agent cannot enable: API test; 11 upper mandatory ceiling: resolver test; 12 REST/MCP/worker/gateway: settings REST + real MCP gateway integration; 13 UI effective/source: Playwright (block reason in existing policy/continuation UI); 14 red→green/review/merge: existing suites; 15 S1/S2/S3: prior acceptance + regression run.

## Границы

Live Managed Acceptance (Firefox, real Keycloak/backend, paid/managed propose) не выполнялся.
