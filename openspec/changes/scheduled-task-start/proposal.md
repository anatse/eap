# Отложенный старт задач и очередь запусков

## Why

Пользователю нужно ставить задачи на ночь: поставить их днём, чтобы агенты стартовали ночью (когда
свободен лимит модели, не мешает работа, дешевле). Сегодня этого нельзя, и ещё хуже: пачку задач
нельзя честно запустить даже «сейчас». Это подтверждено кодом и стендом.

- **У задачи нет времени старта.** В `agent_task` нет поля «не раньше»; задача, ставшая `open`,
  сразу уходит в диспетч (`TaskStatusChanged` → `DispatchPlanner::plan_for`,
  `crates/agent-controller/src/lib.rs:1238`). Внешний агент так же сразу видит её в `list_open_tasks`
  и может взять `claim_task`.
- **Очередь теряет задачи.** Контроллер резервирует intent через `reserve_managed_intent`; когда у
  профиля нет свободного слота, платформа отвечает `409 … is at capacity`
  (`apps/server/src/managed_job_intents.rs:365`), а для coding и propose контроллер ждёт слот ноль
  секунд: `capacity_wait_for(role, …)` ненулевой только для explore
  (`apps/agent-controller/src/lib.rs:219`, вызов `3620`, ожидание `3645`). Событие отбрасывается («managed dispatch blocked:
  durable intent could not be reserved»), а задача остаётся `open` навсегда: ничто её не
  переотправляет. Это видно на стенде 2026-10-06: `the profile is at capacity` при занятом
  единственном слоте профиля `openai-compatible-coding-worker`. Пачка из десятка задач, поставленная
  на 02:00 при `max_concurrency` 1, запустит одну.
- **Механика ожидания уже есть для двух причин.** Intent умеет ждать лимит модели
  (`managed_job_retry.not_before`, change `model-limit-continuation`, REQ-ACI-025…030) и бюджет
  deployment (`managed_job_intent.state = 'waiting_budget'`, `budget_retry_at`, миграция 0174), а
  sweep `list_due_intents` (`apps/server/src/managed_job_intents.rs:187`) подхватывает intent'ы,
  когда причина ожидания прошла. Времени старта и ожидания свободного слота среди причин нет.

## What changes

Новая capability `scheduled-task-start`, REQ-STS-001…006:

- у задачи необязательное время старта `start_not_before`: до него задача не диспетчеризуется и не
  берётся `claim_task`; её можно задать при создании, изменить, снять и задать пачке выбранных задач;
- очередь без потерь для всех ролей: intent, не поместившийся в `max_concurrency` профиля, не
  отбрасывается, а ждёт слот и стартует по мере освобождения, в порядке времени старта и создания;
- старт в срок и после простоя: пропущенное время не отменяет запуск; паузы (execution, deployment,
  лимит модели) и отмена действуют как сейчас;
- видимость и управление: API и страница показывают «стартует в HH:MM UTC» и «в очереди»; снять
  время или «запустить сейчас» может человек.

Повторяющееся расписание (cron) и ночное окно репозитория в этот change не входят
(решение пользователя 2026-10-06).

## Impact

- **Capability:** новая `scheduled-task-start`. Затрагивает поведение `agent-task-orchestration`
  (claim и список открытых задач) и очереди managed-запусков.
- **Код:** `agent_task` (поле, REST/MCP create, patch, claim, list), `managed_job_intent` (очередь:
  `max_concurrency` и `not_before` на intent, гейт в `acquire_lease` и `list_due_intents`),
  `apps/agent-controller` (резервирование без отказа по ёмкости; ожидание слота больше не только у
  explore), страница задач.
- **Миграции:** две колонки (`agent_task.start_not_before`, `managed_job_intent.start_not_before` и
  `max_concurrency`), расширение CHECK состояний intent при необходимости.
- **Зависимости:** опирается на `model-limit-continuation` (паузы и sweep), на
  `ai-product-lifecycle-workbench` (D7: execution-пауза удерживает диспетч) и не должна ломать их
  гейты; см. design.md §4.
- **Документы:** `docs/ru/manual` (страница задач, MCP `create_task`), `openspec/project.md`.
