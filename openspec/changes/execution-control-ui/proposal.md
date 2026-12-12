# Execution Control: Owner hold/release из Web UI над durable execution state

## Почему

Исполнение принятого change после adoption удерживается durable execution hold (SDEL L1, REQ-SDEL-004/005). Снять hold
может только человек (backend: `only a person may release execution`), но **в Web UI нет кнопки release**: `web/src` не
вызывает `execution-release`/`hold`, и на странице change есть только human acceptance, read-only
`ReleaseExplanationCard` и pause/resume/cancel product-process executions. Единственный существующий путь — person-only
REST `POST /repos/{id}/repository-changes/{change_id}/execution-release`, то есть ручной запрос. Это блокирует нормальную
эксплуатацию (например, CAG Stage A нельзя запустить без ручного REST).

Это ровно незакрытая часть **SDEL L4** (tasks 4.1/4.2: «Owner Action», «release change и отдельных задач»), которая
сейчас на HOLD. Этот focused change реализует только surface управления исполнением, не дублируя нормативную семантику
hold/release из REQ-SDEL-004/005.

## Что меняется

- **Change view** (`GET /repos/{id}/changes/{change_id}/view`) отдаёт effective execution state: принят ли change,
  выполнена ли adoption, change-level `execution_release` (held/released) с причиной/автором, число задач, задачи,
  которые смогут выполняться после release, действующие блокеры и Owner Action.
- **Person-only actions** поверх durable state REQ-SDEL-004/005: change-level release, change-level hold (сейчас
  backend-маршрута hold для change нет — добавляется минимальный), task-level release, task-level hold. Agent-токен
  получает 403 (как сейчас).
- **UI**: карточка **Execution Control** на странице change — состояние, причина hold, доступное действие, кнопки
  hold/release для change и для каждой adopted task; после действия состояние и блокеры обновляются из durable-состояния;
  403/конфликт состояния/сеть обрабатываются без ложного «released».
- Инварианты сохраняются: change release не снимает task-specific hold; task release не обходит change-level hold;
  dependencies, execution configuration и прочие eligibility-проверки не меняются; backend eligibility не
  дублируется во frontend; неизвестное состояние не показывается как eligible.

## Чего это не делает

- Не меняет Merge Gate, adoption и dispatcher.
- Не ослабляет person-only авторизацию и не даёт агенту права hold/release.
- Не реализует остальной SDEL L4 (единая eligibility projection, автоматизация) — это остаётся HOLD.
- Не подменяет human acceptance, отказ агента от claim или публикацию версии продукта.

## Соответствие L4 (чтобы не делать повторно)

Этот change закрывает часть L4 task 4.2 (**Owner Action + UI управления held/released**) и минимальную часть 4.1
(**REST-surface hold/release для change**, которого не было). Остальное из 4.1/4.2 (единая eligibility projection,
полный UI-сценарий типов change/correction) остаётся HOLD и учитывается при возврате к SDEL.

## Затронутые существующие требования

- `REQ-SDEL-004` (task hold переживает release change; change hold сильнее task release) — реализуется surface, семантика
  не переопределяется.
- `REQ-SDEL-005` (release независим от eligibility; released task ждёт DAG) — не меняется.
- `REQ-SDEL-010` (eligibility объясняется единообразно; Owner Action) — read-surface использует существующую модель
  блокеров change view.
