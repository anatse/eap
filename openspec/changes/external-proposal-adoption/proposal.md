## Why

Внешний proposal/MR change `repository-mirrors` был слит, затем в change добавили задачи 6.x. Adoption по-прежнему закрепляет исходный `approved_commit` `2de43636bb7a7ad3016a79cec1877c141173c13d` и останавливается с `source_out_of_sync` для `tasks.md`, поэтому materialized tasks нельзя принять через штатный путь. В `crates/agentgw/src/adoption.rs:440-503` pin сначала задаётся из `change.created_from_sha`, а provenance ищется только в `conversation_event` для внутренних proposal. Если такой записи нет, функция возвращает identity `created_from_sha` и не использует merge commit внешнего MR. Это противоречит запросу пользователя: отдельное conversational approval требуется только change'ам с внутренней intent/spec provenance.

Источники: `message:1` (пользовательский запрос дефекта); `file:crates/agentgw/src/adoption.rs:440-503`; `requirement:REQ-AGENT-SDD-011` (authority и SHA должны быть воспроизводимы и привязаны к репозиторию).

## What changes

Добавить явный разбор provenance при adoption. Для change из внутренней intent/spec conversation сохранить проверку точной одобренной пары и approved commit. Для внешнего change подтвердить связанный merged MR, взять проверяемый merge commit как pin и проверить, что текущий OpenSpec tasks.md совпадает с содержимым на этом pin. Если файл изменился после merge, оставить `source_out_of_sync` до следующего подтверждённого merge. Не создавать synthetic conversation approval. Зафиксировать происхождение и pin в identity. Добавить проверки на реальный `tasks.md` артефакт для внешнего merged MR, отсутствие внутренней сессии и post-merge изменение.

## Impact

Затрагивает adoption в `crates/agentgw/src/adoption.rs`, shared REST/MCP вызовы adoption и OpenSpec capability. Новая capability: `external-proposal-adoption`. Существующее поведение внутренних conversational proposals и защита от изменений после merge должны сохраниться.