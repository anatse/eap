## Why

Основной пользовательский процесс EAP — Proposal → Specification → Acceptance →
Adoption → Tasks → Execution → Verification → MR. На живом T1 обнаружились два
самостоятельных разрыва этого процесса.

1. Дефект реализации нельзя выразить без изменения нормативного требования:
   `proposal_check` требует spec delta, поэтому единственным обходом была
   фиктивная `MODIFIED` delta, повторяющая неизменённый REQ-AUTH-001.
2. Adoption материализует задачи сразу `open` с пустыми `skill_tags`;
   controller трактует пустые теги как `coding` и может dispatch-нуть задачу до
   того, как установлена утверждённая execution configuration.

Дополнительно execution configuration закодирована в skill_tags, eligibility
объясняется фрагментами (wait-поля и controller error), а ручное создание
managed-задачи без trace принимается REST/MCP и затем вечно ретраится
controller'ом.

Этот change фиксирует нормативный контракт для исправления перечисленного,
переиспользуя существующие S3, adoption, autonomy и observability contracts.
Он не создаёт Bug Tracking subsystem, второй task lifecycle или второй
execution policy resolver.

Источники: message:1; file:crates/spec/src/proposal_check.rs;
file:crates/metadata/src/agent_task.rs; file:apps/agent-controller/src/lib.rs;
requirement:REQ-AGENT-SDD-003; requirement:REQ-ECI-001; requirement:REQ-MAR-001.

## What changes

1. **D-01 Change classification.** `spec_change.change_class` принимает
   `functional`, `implementation_correction`, `technical_improvement`,
   `operational`. Это отдельная характеристика от
   `repository_change.kind`. Functional требует нормативной delta;
   technical/operational требуют delta, если меняют нормативные требования или
   архитектурные контракты; classification не обходит обязательную
   спецификацию новой функциональности. (REQ-SDEL-001)
2. **D-02 Implementation correction.** Correction допускается без delta при
   прямых ссылках на stable Requirement IDs и подтверждённом расхождении
   observed/expected behavior. Обязательны reproduction, scope, verification
   criteria и evidence. Источник истины — версионируемые OpenSpec artifacts;
   PostgreSQL — структурированная проекция. Нормативный текст не
   переписывается, trace и исторические ссылки сохраняются при archive.
   (REQ-SDEL-002, REQ-SDEL-003)
3. **D-03 Adoption и release.** Adoption атомарно фиксирует execution intent и
   durable hold/release вместе с материализацией задач либо использует
   доказанно race-free контракт. Release — независимая характеристика, не
   линейная state machine; released task может ждать DAG, runtime, slot,
   schedule, budget, configuration и полномочия. Enforcement — и в sweep, и на
   авторитетной границе claim/run creation, с учётом pending intents,
   конкурентных controller, повторной adoption и recovery. Поддерживается
   release всего change и отдельных задач. (REQ-SDEL-004, REQ-SDEL-005)
4. **D-04 Auto-release.** Auto-release определяется утверждённой execution
   start policy и не связан с Strict/Standard Autonomy. Strict может
   auto-release, сохраняя human gates во время исполнения; Standard не
   отменяет явный hold. Auto execution intent — полноценная конфигурация;
   отсутствие Full Pin само по себе не означает неполноту. Агент не снимает
   обязательный hold и не расширяет разрешения. (REQ-SDEL-006)
5. **D-05 Typed execution configuration.** Различаются requested intent,
   resolved effective configuration и immutable Run configuration.
   Change-level конфигурация наследует repository defaults; task-level
   ограничения только сужают. Отдельных независимо редактируемых
   advisor/deadline/budget полей нет. Full Pin задаёт stable id/version, no
   silent fallback. Новые пины — typed fields; skill_tags остаются
   компетенциями и legacy-совместимостью. (REQ-SDEL-007, REQ-SDEL-008)
6. **D-06 Migration.** Исторические задачи не объявляются released
   автоматически. Migration/redeploy не разблокирует cancelled/blocked, задачи
   без trace, с неопределённым SDC target, отозванными полномочиями или
   невалидными пинами; не переписывает approvals, MR, evidence и runs.
   (REQ-SDEL-009)
7. **D-07 Eligibility explainability.** Единое авторитетное объяснение для
   REST, MCP, UI и controller: release, execution intent, разрешённый или
   закреплённый profile/deployment, все действующие блокеры, временные
   ограничения и Owner Action. Enforcement не подменяется UI-проверкой.
   Расширяются существующие wait/explanation mechanisms, второй resolver не
   вводится. (REQ-SDEL-010)
8. **D-08 Managed task creation.** Adoption остаётся основным путём
   инженерных задач. Managed write execution требует trace. REST/MCP не
   создают невалидную dispatch-eligible задачу и не оставляют controller
   бесконечно ретраить структурную ошибку: причина называется либо операция
   отклоняется. Фиктивный repository change не создаётся. (REQ-SDEL-010)

## Impact

Новая capability `specification-driven-execution-lifecycle` (REQ-SDEL-001…010).
Change координирует, но не заменяет:

- `execution-configuration-integrity` (REQ-ECI-001…007) — единственный
  enforcement пинов и S3-инвариантов;
- `spec-change-adoption` / `change-adoption-approval` /
  `external-proposal-adoption` — источник adoption и approval;
- `managed-agent-operability` (REQ-MAR-001/003/010) — объяснимость и recovery;
- `agent-autonomy-policy` (REQ-AAU-001…004) — autonomy остаётся отдельным
  контрактом;
- `system-development-context` (REQ-SDC-001…008) — line/branch binding;
- `intent-traceability` (REQ-INT-001…006) — исходное намерение;
- `process-as-spine` — release как предусмотренная стадия процесса.

Реализация затрагивает `crates/spec`, `crates/metadata`, `apps/server`,
`apps/agent-controller`, `crates/agentgw`, `web/src`. Миграции — additive.

## Bootstrap

L1 (safe adoption/release) нельзя внедрить через adoption до того, как он
существует: adopted task станет dispatch-eligible без hold. Поэтому L1
выполняется как traceable infrastructure task штатного operations change
репозитория; ручная T1-задача, фиктивная delta и прямое изменение БД не
используются. После L1 остальные задачи идут обычным adoption.

## Out of scope

- Bug Tracking subsystem.
- Второй task lifecycle или второй execution policy resolver.
- Отдельные advisor/deadline/budget поля вне execution configuration.
- Переписывание исторических approvals, MR, evidence, runs.
- Платные benchmark-прогоны вне L5.
