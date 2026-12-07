# Design — Specification-Driven Execution Lifecycle

Основание: Owner Design Review «Specification-Driven Execution Lifecycle»
(2026-12-07), решения D-01…D-08 и обязательные уточнения. Нормативная форма —
[spec.md](specs/specification-driven-execution-lifecycle/spec.md). Код не
меняется до merge этого change и adoption задач.

## 1. Подтверждённое существующее поведение

| Факт | Где подтверждено |
|---|---|
| `repository_change.kind` только `spec` / `operations`; у `spec_change` классификации нет | `db/changelogs/0101-repository-change-operations-kind.sql`, `db/changelogs/0067-spec-change.sql` |
| Proposal требует непустой spec delta | `crates/spec/src/proposal_check.rs` (`missing_file`, «the change carries no spec delta») |
| Adoption вставляет adopted task `open` с пустыми `skill_tags` | `crates/metadata/src/agent_task.rs::adopt` |
| Пустые теги трактуются как role `coding` | `apps/agent-controller/src/lib.rs::dispatch_role` |
| Controller sweep берёт open tasks без intent | `apps/agent-controller/src/lib.rs::dispatch_managed_plan` и его вызовы |
| Full/Partial Pin валидируются до dispatch, fail-closed | `REQ-ECI-001…007`, `pin_catalog_violation` |
| Wait/explanation уже частично есть | `dispatch_wait`, `model_limit_wait`, `waiting_explanation` |
| Managed run требует repository change trace | `apps/agent-controller/src/lib.rs:3469` |
| SDC line/branch binding уже вводится | `system-development-context`, REQ-SDC-001…008 |

## 2. Сущности и связи

Не вводится параллельная модель задач. Расширяются существующие:

- **`spec_change.change_class`** — `functional`, `implementation_correction`,
  `technical_improvement`, `operational`. Отдельно от
  `repository_change.kind`.
- **Прямые requirement references** — `change → REQ-…` с ролью
  (`implements|corrects|touches`). Для implementation correction заменяют
  delta как структурную связь, не меняя нормативный текст.
- **Correction metadata** — версионируемые artifacts: `proposal.md` (observed,
  expected, reproduction, scope, verification criteria), `design.md` только при
  наличии архитектурного решения, `evidence/`. PostgreSQL хранит
  структурированную проекцию принятого источника.
- **Execution intent/configuration** — типизированное значение:
  `mode(auto|partial|full)`, `profile_id@version`, `deployment_id@version`,
  ссылка на политику наследования. Scope: change, repository default, task.
  Requested intent → resolved effective configuration → immutable Run
  configuration.
- **Release** — durable `held|released` с автором, временем, причиной и scope
  (change или task). Не заменяет task status.
- **Eligibility** — вычисляемая проекция: release, DAG, runtime/slot,
  schedule, budget, configuration, authority. Может содержать несколько
  блокеров одновременно.
- **`agent_task`, `repository_change`, `dispatch_wait`, `get_change_trace`**
  сохраняются; legacy pins читаются по прежним правилам.

Связь: **Requirement → Change (`change_class` + refs/delta) →
repository_change → adopted task → release → execution intent → Run → MR**.

## 3. Lifecycle

```
draft → proposed → accepted(merge) → adopted (атомарно: tasks + intent + hold)
      → released (change-level или task-level) → eligible (вычисляется)
      → claimed → Run → verified → MR → done → archived
```

- Task lifecycle остаётся `open/in_progress/blocked/done/cancelled`.
- Release не является статусом задачи и не гарантирует eligibility.
- Released задача ждёт DAG/runtime/slot/schedule/budget/config/authority.
- Release change не требует повторного release задач после зависимостей.
- Повторная adoption не дублирует задачи и не снимает ранее установленный hold.
- Hold будущих задач не отменяет уже выполняющийся Run.

## 4. Authorization boundaries

- Classification и correction metadata — автор proposal; принятие — существующий
  human review/merge gate.
- Change-level execution intent — владелец/admin в рамках policy; task-level
  только сужает. Агент не назначает и не меняет конфигурацию (S3/REQ-ECI-005).
- Release — auto-release policy либо Owner Action. Agent не снимает
  обязательный hold и не расширяет разрешения.
- Strict/Standard autonomy не подменяют release policy: Strict может
  auto-release, сохраняя human gates в Run; Standard не обходит hold.
- Migration/archive не расширяют полномочия и не переписывают историю.

## 5. API / MCP / UI

- Change create/import: `change_class`, direct requirement refs, correction
  metadata; validation:
  - functional без delta — отказ;
  - correction без refs/observed/expected/reproduction/verification — отказ;
  - correction не требует design.md, если нет архитектурного решения.
- Adoption: атомарно возвращает задачи с execution intent, release state и
  eligibility projection; если intent/release не определены — задачи held.
  Опциональный release допускается только при полной конфигурации и policy
  allow.
- Release: `POST /changes/{slug}/release` и task-level release с причиной,
  scope и автором.
- Eligibility: единый `GET …/eligibility` для change и task; тот же контракт
  используют REST, MCP, UI и controller.
- Task mutation: typed `execution_configuration`; legacy `skill_tags` pins
  читаются, но не являются целевым способом записи.
- UI: тип change и correction-поля; adopted tasks со состояниями
  held/released/eligible, конфигурацией, всеми блокерами и Owner Action.

## 6. Legacy и migration

- Без пинов → Auto; profile only → Partial; profile + deployment → Full;
  некорректная комбинация → fail closed. Legacy Partial никогда не читается
  как Full.
- Если одновременно есть typed configuration и legacy pins, авторитетна
  typed configuration; конфликт блокирует dispatch.
- Additive migration: `change_class` default `functional` для исторических
  changes; refs/execution/release nullable; legacy задачи без release не
  разблокируются автоматически.
- Migration/redeploy не запускает cancelled/blocked, задачи без trace, с
  неопределённым SDC target, отозванными полномочиями или невалидными пинами.
- Исторические Run configuration, approvals, MR, evidence и runs неизменны.

## 7. Bootstrap L1

До L1 adoption не может безопасно материализовать собственную реализацию.
L1 выполняется как traceable infrastructure task штатного operations change
репозитория. Это не ручная T1-задача и не обход trace: операция имеет
`repository_change_id`, Agent Run, MR и evidence. После L1 (hold/release
enforcement) L2–L5 adopt'ятся обычным путём.

## 8. DAG реализации

- **L1** Safe Adoption & Release: atomic materialization, release enforcement
  на sweep и claim/run, pending intents, concurrent controllers, re-adoption,
  recovery, migration acceptance.
- **L2** Implementation Correction: classification, validation, refs, trace,
  archive; независим от L1.
- **L3** Typed Execution Configuration: intent/resolved/run, change-level,
  inheritance, authorization, legacy conflict, auto-release policy; зависит
  от L1.
- **L4** Unified Eligibility & UI: projection и пользовательский сценарий;
  зависит от L1, L2, L3.
- **L5** SDD Live Acceptance: T1 для REQ-AUTH-001 через полный lifecycle;
  зависит от L2, L3, L4.

L1 и L2 могут идти параллельно после принятия контракта и adoption.

## 9. Coordination и active claims

Проверено перед подготовкой change; ни один активный claim не затронут.

| Change | Состояние на 2026-12-07 | Решение |
|---|---|---|
| `execution-configuration-integrity` | 7/7 задач done, repo change IN_PROGRESS | не редактировать; переиспользовать REQ-ECI-001…007 |
| `change-adoption-approval` | 2 done, 1.3 open | не редактировать; ссылаться на контракт |
| `spec-change-adoption` | PLANNED | не редактировать |
| `external-proposal-adoption` | PLANNED | не редактировать |
| `managed-agent-operability` | 6.10 in_progress, 6.14/8.1 blocked | не редактировать; расширять объяснимость после |
| `system-development-context` | 2.2/2.3 in_progress, остальные blocked | не редактировать; SDC binding переиспользуется |
| `agent-autonomy-policy` | 5/5 done | release policy остаётся отдельной от autonomy |
| `intent-traceability` | PLANNED | ссылаться на REQ-INT-001…006 |
| `process-as-spine` | 1.1 open, остальные blocked | не редактировать; release — стадия процесса |

Этот change — единственный координационный контракт для перечисленных
пробелов. Он не редактирует in-flight changes и не создаёт конкурирующих
capability. L1 bootstrap идёт через штатный operations change; L2–L5 — через
adoption после merge контракта.
