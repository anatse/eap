# Webhook на смену статуса задачи + видимость привязки к OpenSpec на самой задаче

## Почему

Пользовательская находка (`tasks/errors_11.09.2026`, пункт 7): "Добавить возможность навешивать
webhook на изменение статуса задач, как самих задач, так и задач в openspec и задача, если у неё
есть привязка к openspec также должна эту привязку показывать, как и openspec."

Проверено напрямую, не предположено:

- Исходящие webhook'и (`apps/server/src/webhooks.rs`, P1-14) сегодня доставляют ровно одно
  событие — `RepositoryUpdated` (push). Собственный doc-комментарий модуля говорит об этом прямо:
  "Only `RepositoryUpdated` triggers a delivery in this phase." `webhook_config`
  (`db/changelogs/0014-webhook.sql`) не несёт ни одного поля-дискриминатора событий — подписка
  всегда на всё, что есть, а есть только push. `webhook_delivery`'s натуральный ключ
  (`webhook_config_id, repo, ref_name, old_oid, new_oid`) — форма git push, у задачи нет ни
  `ref_name`, ни oid-пары, так что просто добавить строку в ту же таблицу нельзя без обобщения
  схемы.
- Смена статуса `agent_task` (`claim`/`release`/`complete`/`cancel`,
  `crates/metadata/src/agent_task.rs:388-421`) сегодня не публикует вообще никакого события — ни
  outbox-строки, ни Kafka-топика. Это не расширение существующего канала, а совершенно новая
  труба. Реальный прецедент для неё уже есть в том же файле: `crates/agentgw/src/lib.rs`'s
  `record_feedback_event` (`:1454-1465`, "Publishes a corrective-feedback event through the same
  transactional outbox used by REST handlers") и явный комментарий рядом с MCP-путём
  `open_merge_request` (`:7532-7534`, "The MCP path owns the metadata insert directly, so it must
  also publish the same outbox event as the REST route") — то есть REST и MCP каждый независимо
  публикуют один и тот же логический outbox-event после своей собственной записи, а не через общий
  слой в `crates/metadata`. Задачу можно claim/release/complete и по REST
  (`apps/server/src/agent_tasks.rs`), и по MCP (`crates/agentgw/src/lib.rs::claim_task/
  release_task/complete_task`) — оба пути должны публиковать одно и то же событие.
- Привязка задачи к OpenSpec уже есть в схеме — `agent_task.spec_change_task_id`/
  `repository_change_id` (`db/changelogs/0070-agent-task-spec-links.sql`), уже отдаётся REST
  (`apps/server/src/agent_tasks.rs::AgentTaskResponse`) и MCP (`crates/agentgw/src/lib.rs`,
  `Task.spec_change_task_id`). Но фронтенд её не показывает вообще: `AgentTaskInfo`
  (`web/src/api.ts:1085-1101`) не несёт этих полей, и `RepoTasksPage.tsx` нигде их не использует
  (подтверждено grep'ом — ноль совпадений). Только `RepoSpecPage.tsx` показывает связь, и только
  с обратной стороны — от спеки к адаптированной задаче (`:825-925`, join по `spec_change_task_id`,
  бейдж статуса, текст требования `section`/`number`/`text` из `spec_change_task`). Пользователь
  прав: с самой задачи эта же связь не видна вовсе, хотя данные для неё уже есть.

## Что предлагается

Новая capability `task-webhooks` (ни одна существующая — `agent-execution-policy`,
`agent-native-sdd`, `agent-observability`, `agent-working-agreement`, `code-review`,
`operational-resource-efficiency`, `pilot-execution` — не про доставку событий или про отображение
существующей связи на задаче).

1. **Новое исходящее событие `task_status_changed`.** Публикуется транзакционно тем же способом,
   что уже показывает `record_feedback_event`/`open_merge_request`'s MCP-путь — по одной вставке в
   `outbox` на каждой из точек, меняющих статус: REST (`claim_task`/`release_task`/
   `complete_task`/`cancel_task` в `apps/server/src/agent_tasks.rs`) и MCP (`claim_task`/
   `release_task`/`complete_task` в `crates/agentgw/src/lib.rs`; `cancel_task` MCP-инструмента
   сегодня нет — эмиссия остаётся только на REST-пути для отмены). Применяется к любой задаче
   (`agent_task`) — и обычной, и адаптированной из OpenSpec: это одна и та же таблица, разница
   только в том, заполнены ли `spec_change_task_id`/`repository_change_id`.
2. **`webhook_config` получает подписку на события.** Новое поле `events` (список типов событий,
   по умолчанию — только `push`, чтобы уже существующие webhook'и не начали внезапно получать
   новый тип доставки без явного решения администратора репозитория). Админ может создать или
   отредактировать webhook так, чтобы он также подписался на `task_status_changed`.
3. **Payload несёт привязку к OpenSpec, когда она есть.** Если у задачи заполнен
   `spec_change_task_id`, payload включает то же самое, что уже показывает `RepoSpecPage.tsx` со
   своей стороны — slug/название change'а, `section`/`number`/`text` исходной строки требования —
   а не голый UUID.
4. **Задача сама показывает свою привязку к OpenSpec, там же, где показывает остальное.**
   `RepoTasksPage.tsx` (и/или деталь задачи) рендерит бейдж/ссылку на источник — ту же
   идентифицирующую информацию (slug change'а + section/number), что уже видна с обратной стороны
   в `RepoSpecPage.tsx` — когда `spec_change_task_id` у задачи заполнен.

Явно НЕ входит в этот change (назвать, не замолчать):
- Событие на *создание* задачи — только на смену статуса, буквально по формулировке находки.
- Реструктуризация `webhook_delivery`'s идемпотентности для push-событий — её натуральный ключ и
  поведение остаются как есть; новая схема добавляется рядом, не переписывая существующую.
- `cancel_task` через MCP — такого инструмента не существует сегодня; emission на отмену остаётся
  REST-only, пока (и если) MCP не получит собственный `cancel_task`.

## Impact

- Новая capability `task-webhooks`, префикс `TWH`.
- `db/changelogs/` — новая миграция: `webhook_config.events`, обобщение `webhook_delivery` под
  второй тип события.
- `apps/server/src/agent_tasks.rs`, `crates/agentgw/src/lib.rs` — эмиссия события на 7 точках
  смены статуса (4 REST + 3 MCP).
- `apps/server/src/webhooks.rs` — второй Kafka-топик в `spawn_consumer`, фильтр доставки по
  `webhook_config.events`, обогащение payload'а OpenSpec-привязкой.
- `web/src/pages/RepoWebhooksPage.tsx`, `web/src/pages/RepoTasksPage.tsx`, `web/src/api.ts` —
  выбор событий при создании/редактировании webhook'а; отображение привязки на самой задаче.
- Не зависит от других открытых change'ов.

## Критерий результата

Реальный webhook, подписанный на `task_status_changed`, получает доставку при `claim`/`release`/
`complete`/`cancel` задачи — и обычной, и адаптированной из OpenSpec (во втором случае payload
несёт slug change'а и section/number исходного требования). `RepoTasksPage.tsx` показывает
привязку к OpenSpec на самой задаче, когда она есть, без обращения к MCP/REST вручную.
