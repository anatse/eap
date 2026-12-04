# Evidence index — Gate A / Gate B0

Все идентификаторы относятся к испытанию 3–4 декабря 2026 года на стенде EAP. Публичные материалы не содержат
секретов; внутренние URL и токены не приводятся.

| Что | Идентификатор |
|---|---|
| PR #8 | https://github.com/anatse/eap/pull/8, base `b88198cb3e6cf70fd2c2cbb232e9142274410472` |
| Исходный head PR #8 | `6c85c5972fa1c94fb395c9a807d6d531e540c288` |
| Исправление оракула | `8d5a279aabd6dc328eec23118bbea202e8009c3d` |
| Ветка PR | `docs/verified-agent-showcase` |
| Платформа | `79d010a6af2ca869c815554fa55633eb43bfb78c` |
| Validation image (Gate A) | `rust-validation:1.98.1-cargo-cache` |
| Showcase-validator (Gate B0) | registry digest `sha256:b07d31a0b55ed55a2e3fe57995a0d81ab1d954edf463ef73eb9fe2f0bac1085c`; allowlist applied, disallowed image refused |
| Demo repo / negative MR | `d3b25498-a149-4f0c-a2bb-812f52cc2573`, main `dae69aa…`; MR `1f05a475-6a27-4fcd-b60e-7574881cdd3d`, SHA `7fe6487…`; validation `cf3b1ad2…`, Job `agent-validate-cf3b1ad2…`, check `8fee30ef…` |
| Rust в image | 1.98.1 |
| Baseline candidate | `demo/fixtures/agent-showcase/src/auth/session.rs`, sha256 `91ba548facde5f8d3fd326f382dc5a7a7570e9983d6b3cacd520a4109e50d08f` |
| Gate A oracle (2 теста, history) | sha256 `368ce394884b6a7942ca615c760d73fc7d9ac09e2adfe2ce0431189b68400be9`; RED 1 failed/1 passed, positive 2/2 |
| Gate B0 oracle (4 теста, actual) | sha256 `578cb03f9541729adf65c5c0dc664d2d692f4f613aefb264d447ed5b1aa2c96e`; RED 2 failed/2 passed, positive 4/4 |
| Behavioral merge gate | validation `cf3b1ad2…`, check `8fee30ef…` failure, `GATE_BLOCKED` по `agent/validate` |
| Gate A positive control (2 теста) | 2/2 passed, exit 0 |
| `cfg(test)`-подмена | исходный оракул 2/2 passed; исправленный — RED, exit 101 |
| Validation binding | `validation_execution.implementation_sha` + Check Run `(repo, sha, context)`; успешный `58daaeb4` |
| MCP | 224 run'а `opencode` (agent) за 7 дней |
| Managed | controller работает; 17 managed-run'ов за 7 дней |
| Токены | 9 419 из 9 474 usage-событий; денежный cost не заполнен |
| Gate B0 | `gate-b0-report.md` — B0.1–B0.4 PASS (behavioral RED получен); B0.5 BLOCKED: approval `2a3d743b…`, continuation `de75a4c3…` без Job |
| Final review | `final-engineering-review.md` — итог испытания, Engineering NO GO для Gate B1 |
| Product findings | `product-findings.md` — F-01…F-06 для архитектурного решения |
| Blocker record | `blocker-managed-approval-resume.md` — отдельная проблема approval→resume для устранения |
| Gate B1/C | NOT RUN; PR #8 остаётся Draft |
| Managed probe | task `fa371b18…`, intent `ea02dbc9…`, run `1cb52858…`, policy `c0ff9869…`, approval `2a3d743b…`, continuation `de75a4c3…` |

Доказательства, которые **не** получены и не должны упоминаться как готовые: полный живой
многоагентный сценарий, GREEN на результате managed-агента, видео и скриншоты Gate C.
Поведенческий отказ merge gate и отрицательный результат уже получены — см. validation/check выше.

## Визуальные доказательства

| Состояние | Файл |
|---|---|
| REQ-AUTH-001 | `screenshots/spec-req-auth-001.png` |
| Отрицательный MR и GATE_BLOCKED | `screenshots/negative-mr.png` |
| SHA отрицательного кандидата | `screenshots/negative-mr-commits.png` |
| Failed check `agent/validate` | `screenshots/negative-mr-checks.png` |
| Четыре поведенческих теста (RED) | `screenshots/validation-red.png` |
| Managed run, policy escalation и waiting_human | `screenshots/managed-run-human-gate.png` |
| Continuation run (created, без Job) | `screenshots/continuation-run.png` |
| Approvals после решения (пусто) | `screenshots/approvals-after-decision.png` |

Ограничение: UI не показывает историческую запись approval — только текущую очередь. Решение
человека `2a3d743b…` подтверждается API/БД-идентификаторами; скриншот доступен только для пустой
очереди после решения.

## Закрытие контура

Continuation run `de75a4c3…` — `cancelled`; grant `13a36306…` отозван; task `fa371b18…` —
`cancelled`; negative MR `1f05a475…` — `closed` без merge. Исходный run `1cb52858…` оставлен
`waiting_human` как историческое доказательство; grant отозван, Job завершён. Новых Job и
запусков нет. History/approval/validation/check/recovery records сохранены.
