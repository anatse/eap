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

**Допустимое сужение.** Auto → Partial/Full при наличии полномочий; Partial → Full только с тем же закреплённым
`profile_id@version`; Full → тот же Full (идемпотентно). Замена закреплённых identity/version и переход к менее
ограниченной конфигурации запрещены. Различаются отсутствие task override, наследуемое значение и явно заданный Auto;
отсутствие legacy pin не разрешает ослабить inherited Full Pin. Обязательные policies и authorization имеют приоритет.

**Машиночитаемое представление correction.** Versioned OpenSpec artifact `change.yaml` рядом с `proposal.md`:
`change_class`, `requirements: [{id, relation: implements|corrects|touches}]`; observed/expected/reproduction/scope/
verification остаются в `proposal.md` и `evidence/`. PostgreSQL проецирует `change_class` и direct refs; это не
альтернативная редактируемая спецификация. Успешная proposal validation не является Owner Acceptance.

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

**Effective release.** Durable state хранится раздельно: `repository_change.execution_release` (change hold) и
`agent_task.execution_release` (task-specific hold). Effective release = released только когда released оба. Поэтому change
hold имеет приоритет; task release не обходит change hold; release change не снимает task-specific hold; повторная adoption
сохраняет существующие ограничения. Release идемпотентен. Hold до claim блокирует запуск; при pending intent он не даёт
lease и блокирует authoritative claim/run boundary, не удаляя историю intent. Hold после успешного claim не отменяет уже
начатый Run. Изменение конфигурации до claim исключает устаревший intent через существующие generation/fencing mechanisms.

**Auto-release.** Auto-release — свойство execution start policy, не Strict/Standard Autonomy. Strict может auto-release,
сохраняя human gates в Run; Standard не обходит явный hold. Auto execution intent — полная конфигурация; отсутствие Full
Pin само по себе не делает её неполной.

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
  changes; refs/execution/release nullable. Исторические execution-release
  остаются `NULL` («старше hold»), а не `released`; default `released` — только
  для новых строк. `NULL` не даёт нового разрешения и не разблокирует
  cancelled/blocked/без trace/невалидные пины.
- Migration/redeploy не запускает cancelled/blocked, задачи без trace, с
  неопределённым SDC target, отозванными полномочиями или невалидными пинами.
- Исторические Run configuration, approvals, MR, evidence и runs неизменны.

## 7. Bootstrap L1

До L1 adoption не может безопасно материализовать собственную реализацию.
L1 выполняется как traceable infrastructure task штатного operations change
репозитория. Это не ручная T1-задача и не обход trace: операция имеет
`repository_change_id`, Agent Run, MR и evidence. Bootstrap task MUST ссылаться
на REQ-SDEL-004/005/009 и tasks 1.1–1.3; отдельной bootstrap subsystem нет.

После engineering acceptance evidence фиксируется в tasks.md отметкой `[x]`
для 1.1–1.3 с ссылкой на коммит, тесты и acceptance. Последующий adoption
материализует эти строки как `done` штатным механизмом (`spec_change_task.done`)
и не открывает их повторно; отмечать done без подтверждённого evidence
запрещено. После L1 L2–L5 adopt'ятся обычным путём.

**Mixed-version rollout.** Старый controller не обходит release gate: server
фильтрует held tasks из `undispatched`/due intents/retries и отклоняет run
creation и claim на authoritative boundary. Pending intents предыдущей версии
архитектуры не получают lease, пока change/task held. Новый adoption lifecycle
не активируется, пока server и controller не подтвердят совместимость на
redeploy; это проверяется до первого adoption.

## 8. DAG реализации

- **L1** Safe Adoption & Release: atomic materialization, release enforcement
  на sweep и claim/run, pending intents, concurrent controllers, re-adoption,
  recovery, migration acceptance.
- **L1** Safe Adoption & Release: durable hold/release, atomic materialization,
  change-level и task-level hold, enforcement на sweep и claim/run, pending
  intent invalidation/fencing, идемпотентность, concurrent safety, migration и
  mixed-version rollout. L1 не зависит от typed configuration L3 и использует
  существующий ECI contract.
- **L2** Implementation Correction: classification, validation, refs, trace,
  archive; после L1.3 и deployment acceptance; может идти параллельно с L3.
- **L3** Typed Execution Configuration: intent/resolved/run, change-level,
  inheritance, authorization, legacy conflict, auto-release policy; после L1.3
  и deployment acceptance; 3.3 после 3.2.
- **L4** Unified Eligibility & UI: projection, D-08 managed task integrity и
  пользовательский сценарий; после 1.3, 2.2 и завершения L3.
- **L5** SDD Live Acceptance: T1 для REQ-AUTH-001 через полный lifecycle;
  только после завершения всех L1–L4 и отдельного Owner GO.

L1.1–1.3 и engineering acceptance/redeploy идут первыми; L2 и L3 могут идти
параллельно при отсутствии conflicting claims. T1 не начинается до migration
и legacy/authorization acceptance.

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
