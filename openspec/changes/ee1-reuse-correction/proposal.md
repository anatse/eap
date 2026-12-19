# Коррекция интеграции: run_required_acceptance через единый план верификации

## Why

Измеренный after-кейс (docs/ee/ee1-acceptance-after-4.1.md, execution records f479359d + 12 acceptance executions на SHA 99510421d, 2026-12-19) показал: путь run_required_acceptance обходит реализованные в EE-1 компоненты. Каждый из 12 запросов создал собственный pod; переиспользования trusted results suite нет; дедупликации одинаковых задач между разными сценариями нет; 4 повторных исполнения по identity — та же структура, что в baseline до EE-1. Engineering Acceptance EE-1 — NO GO; владелец одобрил коррекцию интеграции (решение в этой сессии, message:1; decision 61507d2b на MR e425b07f).

Наблюдаемое поведение (reproduction): `run_required_acceptance_impl` (crates/agentgw/src/tools/change_write.rs) безусловно вызывает `run_validation_with_commands` → `reserve_validation_execution` — физическое исполнение резервируется всегда. `VerificationPlanner` (crates/metadata/src/verification_planner.rs) и trusted results (verification_manifest / verification_result) этим путём не консультируются; идемпотентность reserve — по scope+check_context+SHA, а check_context содержит scenario_key, поэтому разные сценарии с одинаковыми обязательствами дают разные ключи.

Ожидаемое поведение (REQ-UVE-006, REQ-UVE-007): при вызове run_required_acceptance платформа определяет обязательные test identities и конфигурацию, ищет совместимые trusted results на exact candidate SHA; при полном покрытии формирует acceptance evidence без создания Job; при частичном — планирует только недостающие совместимые workloads; при активном совместимом исполнении ожидает его результат без дублирующего Job; применяет acceptance projection и обновляет авторитетный Merge Gate. Разные scenario keys с одинаковыми обязательствами не порождают повторных физических исполнений; осознанное повторное тестирование — только по явно предусмотренной retry/revalidation policy.

## What changes

Только связывание существующих компонентов; новый планировщик, реестр результатов или параллельный механизм приёмки не создаются:

1. **Планирование на entry point** (REQ-UVE-004, REQ-UVE-005, REQ-UVE-006): `run_required_acceptance_impl` перед резервированием строит план через `VerificationPlanner` по обязательным test identities сценария (задача из binding, фильтры, конфигурация) на exact SHA: reused (trusted passed результаты совместимого исполнения), active (planned/queued/running совместимое исполнение — durable intent), missing (недостающие проверки одним совместимым workload).
2. **Evidence без Job** (REQ-UVE-006, REQ-UVE-008): при полном покрытии — acceptance evidence из acceptance projection (task 3.1) по trusted results suite; ответ run_required_acceptance называет source execution и reused identities; физическое исполнение не создаётся.
3. **Частичное покрытие** (REQ-UVE-005): резервирование только недостающих tasks сценария (не всего workload, если часть покрыта или исполняется).
4. **Дедупликация обязательств** (REQ-UVE-007): workload identity для intent строится по обязательствам (тесты+конфигурация+SHA), а не по scenario_key/check_context; конкурентные и повторные запросы с одинаковыми обязательствами дают один intent.
5. **Fail-closed сохраняется** (REQ-UVE-009, REQ-UVE-010): failed/incomplete/ignored/skipped/zero-test/недостоверные результаты не создают положительного evidence; несовместимая конфигурация или другой SHA запрещают reuse; исторические records не переписываются.

## Impact

- `crates/agentgw` (run_required_acceptance path), `crates/metadata` (planner, verification results, projection) — потребление существующих API; crates/spec при необходимости типизации.
- Контракт MCP-ответа run_required_acceptance дополняется фактами плана (reused/active/missing), обратно совместимо.
- Merge Gate и MR UI потребляют то же состояние авторитетного gate — изменений контракта UI нет.
- Проверка PASS: повторный замер SDEL 2.2 на новом закреплённом кандидате (1 suite → 12 acceptance-запросов) + реальный MR с этими обязательствами через authoritative Merge Gate и MR UI.

Источники: message:1, file:crates/agentgw/src/tools/change_write.rs, file:crates/metadata/src/verification_planner.rs, file:docs/ee/ee1-acceptance-after-4.1.md