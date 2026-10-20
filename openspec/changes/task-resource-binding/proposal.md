# Привязка задачи change'а к репозиторию (фаза Ф1a архитектуры v2)

## Why

Первый срез фазы Ф1 из change `architecture-v2` (решение пользователя 2026-10-15: исправление
дефекта adopt идёт в Ф1; решение о нарезке Ф1 на Ф1a и Ф1b — 2026-10-20). Дефект найден
spike'ом 2.4 ([evidence](../architecture-v2/evidence/2.4-task-entities.md), прогон 4, раздел 7.5
`design.md` архитектуры v2) и подтверждён повторным чтением кода `master` `f9ae856dd`:

- `AgentTaskRepository::adopt` вставляет `agent_task` для каждой строки `spec_change_task`
  change'а без фильтра по репозиторию (`crates/metadata/src/agent_task.rs:722-740`,
  `WHERE sct.spec_change_id = $1`).
- Автоматическое принятие proposal'а вызывает `adopt` в цикле по всем `repository_change`
  change'а (`apps/server/src/proposal_adoption.rs:183-199`).
- Ограничить это нечем: `scope.yaml` содержит только список `repo_id` и отвергает другие поля
  (`apps/server/src/spec_import.rs:143-152`, `deny_unknown_fields`); у строки `tasks.md` нет
  привязки к репозиторию (`crates/spec/src/task_line.rs` не знает такого поля).
- Прогон 2026-10-15 на реальной БД: 3 строки `tasks.md`, 2 репозитория в scope → 6 задач,
  каждый репозиторий получил все три.

Для change'а с одним репозиторием (весь текущий MVP) дефект не проявляется. Для change'а на
несколько репозиториев managed dispatcher получает задачу бэкенда в репозитории фронтенда и
наоборот [прогон 2026-10-20: платформа принимает резерв и создаёт run для чужой
копии, см. `evidence/dispatch-of-misplaced-task.md`; работа worker'а не прогонялась].

## What changes

- Строка `tasks.md` может объявить репозиторий, в котором выполняется задача: сегмент
  `репозиторий: <path>` в её группе метаданных (решение TRB-D2).
- `adopt` создаёт задачу только в репозитории, к которому привязана строка.
- Строка без привязки: в change'е с одним репозиторием идёт в него (как сегодня), в change'е с
  несколькими — `adopt` отказывает с перечнем строк (решение TRB-D3); проверка при записи proposal'а видит
  только scope своего пути (сейчас один репозиторий, TRB-D5).
- Привязка к репозиторию вне `scope.yaml` change'а отвергается там же: при записи proposal'а по её scope и в
  `adopt` по фактическому `scope.yaml`.
- Зависимость между задачами разных репозиториев одного change'а — открытый вопрос (design,
  «Открыто»).

Не входит (Ф1b): `EngineeringChange` как корень области, версия `WorkGraph`, `ResourceRef` не
репозитория (`deployment_unit` и т.д.), `work_package_id`, nullable `repo_id`, карта задач в
`scope.yaml`.

## Impact

- Capability: новая `task-resource-binding` (REQ-TRB-001…005).
- Код: `crates/spec/src/task_line.rs`, `crates/spec/src/proposal_check.rs`,
  `crates/metadata/src/agent_task.rs` (`adopt`), `apps/server/src/proposal_adoption.rs`.
  `worker.rs` и `controller/lib.rs` не затронуты. Миграции БД нет (TRB-D4, рекомендация).
- Документы: описание формата строки в `openspec/config.yaml` (`rules.tasks`).
- Зависимости от других change'ов: нет. Не пересекается с `model-gateway`.
- Ограничение: до исправления обход — один change на один репозиторий; после — строки с
  привязкой. Уже принятые change'ы не перезаписываются.
