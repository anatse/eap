## Правила исполнения

Изменение выполняется через Agent Run и MCP. Развилки, не решённые в design.md на момент
адопции, останавливают задачу, а не решаются внутри реализации.

| Сложность | Задача |
| --- | --- |
| средняя | Миграция: `webhook_config.events TEXT[] DEFAULT '{push}'`; обобщение `webhook_delivery` под `event_type` + task-специфичные nullable-колонки + два частичных уникальных индекса (design.md, Развилка 1–2). `crates/metadata` (или прямой SQL в `apps/server`, где уже живут обе таблицы) — методы чтения/записи под новую форму. |
| высокая | Эмиссия `task_status_changed` на всех 7 точках смены статуса — 4 REST (`apps/server/src/agent_tasks.rs::claim_task/release_task/complete_task/cancel_task`) + 3 MCP (`crates/agentgw/src/lib.rs::claim_task/release_task/complete_task`), тем же паттерном, что уже показывает `record_feedback_event`/`open_merge_request`'s MCP-путь (design.md, Развилка 3–4). Payload обогащается OpenSpec-привязкой (slug/section/number), когда `spec_change_task_id` заполнен. Реальные тесты: доставка при переходе и через REST, и через MCP; payload с привязкой и без. |
| средняя | `apps/server/src/webhooks.rs`: второй Kafka-топик в `spawn_consumer`, фильтр доставки по `webhook_config.events`; REST create/patch webhook принимает и возвращает `events`. Реальный интеграционный тест: webhook без подписки на `task_status_changed` не получает доставку; webhook с подпиской получает. |
| низкая | `web/src/pages/RepoWebhooksPage.tsx`: выбор событий при создании/редактировании webhook'а; `web/src/api.ts`: `events` на `WebhookConfigInfo`/create/patch. |
| низкая | `web/src/pages/RepoTasksPage.tsx` + `web/src/api.ts`: `AgentTaskInfo` получает `spec_change_task_id`/`repository_change_id`; задача с привязкой показывает бейдж/ссылку на исходное требование (slug change'а, section/number), той же идентифицирующей информацией, что уже показывает `RepoSpecPage.tsx` со своей стороны. |
| низкая | Сквозная проверка на `dogfood`: реальный webhook, подписанный на `task_status_changed`, получает доставку при claim/release/complete и обычной, и адаптированной из OpenSpec задачи (во втором случае — с привязкой в payload); `RepoTasksPage.tsx` показывает привязку в реальном интерфейсе. Зафиксировать через commit, MR, Activity. |

## Задачи

- [ ] 1.1 Миграция + обобщение `webhook_delivery`/`webhook_config` под второй тип события.
- [ ] 1.2 Эмиссия `task_status_changed` на всех 7 точках смены статуса (REST + MCP), обогащение payload'а OpenSpec-привязкой; реальные тесты.
- [ ] 1.3 `webhooks.rs`: доставка нового события, фильтр по подписке; REST create/patch webhook.
- [ ] 1.4 `RepoWebhooksPage.tsx`: выбор подписки на события.
- [ ] 1.5 `RepoTasksPage.tsx`: отображение привязки задачи к OpenSpec.
- [ ] 1.6 Сквозная проверка на `dogfood`. Зафиксировать через commit, MR, Activity.
- [ ] 1.7 Служебная задача той же адопции — существует только чтобы задача 1.6 могла claim/complete живую задачу, адаптированную из OpenSpec, под реальным вебхуком на dogfood (REQ-TWH-003: payload несёт slug/section/number, а не только id). Не несёт собственного продуктового кода.
- [ ] 1.8 Вторая служебная задача той же адопции — задача 1.7 уже завершена (терминальный статус, не переоткрыть), а после найденного и исправленного в 1.6 пробела с валидацией URL нужна свежая адаптированная задача, чтобы подтвердить REQ-TWH-003 на реальной доставке. Не несёт собственного продуктового кода.
