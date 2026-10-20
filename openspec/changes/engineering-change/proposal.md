# EngineeringChange и WorkGraph (фаза Ф1b архитектуры v2)

## Why

Ф1b — остаток фазы Ф1 после Ф1a (`task-resource-binding`, влит 2026-10-20). Источник: `architecture-v2`,
`design.md`, раздел 24 (строка Ф1), разделы 7 и 8. Проверка кода `master` `c2ef7544a`:

- Ф1a закрыл привязку строки к репозиторию, рёбра между репозиториями и отказ до первой задачи
  (`openspec/changes/task-resource-binding/evidence/`). Change на несколько репозиториев теперь даёт задачи
  в своих репозиториях с рёбрами, а `agent_run` уже несёт `spec_change_id`, `repository_change_id` и
  `agent_task_id` (`db/changelogs/0079-agent-run.sql:11`). Часть exit-критерия Ф1 выполнена.
- «Один граф» одним ответом получить нельзя. `list_change_tasks` отдаёт задачи, сгруппированные по репозиториям,
  и на change с 24 задачами возвращает около 69 тыс. символов, на change с 48 задачами — около 88 тыс.
  (наблюдалось 2026-10-20 на `model-gateway` и `ai-product-lifecycle-workbench`). Граф читают кусками.
- Определение пакета меняется на месте и истории не оставляет. Повторный импорт обновляет строку
  (`crates/spec/src/store.rs:2577`, `UPDATE spec_change_task SET text = …`), а `agent_task` сохраняет прежние
  название и описание (`ON CONFLICT … DO NOTHING` в `adopt`): наблюдалось 2026-10-20, когда после правки
  `tasks.md` `list_change_tasks` показал старый `title` и новые вычисленные поля. `spec_execution_plan` —
  одна запись на change (`UNIQUE (spec_change_id)`, `db/changelogs/0130-spec-execution-plan.sql`), версии графа
  она не несёт.
- Граф не проверяется до создания задач. Цикл через репозитории обнаруживает `add_dependency` уже после вставки
  и обрывает `adopt` (`crates/metadata/src/agent_task.rs:805`); это ограничение Ф1a записано в
  `evidence/1.5-cross-repository-dependency.md`.
- `repo_id` обязателен у `agent_run`, `context_pack`, `product_process_execution` и `managed_job_intent`
  (`db/changelogs/0079`, `0082`, `0177`, `0124`).

## What changes

- Capability `engineering-change`: граф change'а читается одним компактным ответом; граф проверяется до создания
  задач; у графа есть версия, и изменение определения после принятия не затирает прежнее; старые данные читаются.
- Объём остальной части Ф1 (контракт пакета, ресурсы не-репозиториев, `work_package_id`, nullable `repo_id`)
  вынесен на решение пользователя в `design.md`, с вариантами, ценой и рекомендацией. Предлагаемый срез уже
  раздела 24: поля без потребителя не вводятся.
- Код не входит в этот документальный change.

## Impact

- Capability: новая `engineering-change` (REQ-ENC-001…004).
- Код последующей реализации: `crates/spec` (проверка графа, чтение), `crates/metadata` (версия графа,
  additive-миграции), `apps/server/src/spec_api.rs` и `proposal_adoption.rs`, `crates/agentgw/src/tools/spec_change.rs`.
  `worker.rs` и `controller/lib.rs` не затрагиваются.
- Зависимости: `task-resource-binding` (влит). Реализация по AV2-D7 идёт после приёмки workbench 5.1; на 2026-10-20
  задача 5.1 в статусе `in_progress`. Допустим ли более ранний старт аддитивных срезов — решение D6.
- Не входит: жизненный цикл и Evidence (Ф2), оркестрация нескольких репозиториев (Ф4), контекст и grant на весь
  change (Ф4–Ф5), исполнение не-репозиторных ресурсов (Ф6).
