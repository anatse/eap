## Why

Исходный proposal MR `c6f4216b-ed2a-4c3a-9d74-22f19b4e56d1` закрепил commit `2de43636bb7a7ad3016a79cec1877c141173c13d` с задачами 1–5. Позднее отдельный MR `80f40985-d194-4a61-b739-3b039a6cc172` был слит commit `f79da2381d44669363a93003c5c854956b763248` и расширил тот же change задачами среза 6; полный tasks.md на этом commit содержит задачи 1–6.9. Текущий System change хранит 16 задач и `created_from_sha` равен `f79da238…`, но `preview_spec_change_adoption` всё ещё выбирает первоначальный `approved_commit` `2de43636…` и возвращает `source_out_of_sync`.

В `crates/agentgw/src/adoption.rs:440-503` fence начинает с `change.created_from_sha`, но затем выбирает conversation provenance исходного proposal по change slug и заменяет authority на его старый approved commit. Поздний merged amendment не участвует в выборе pin. Нужно сохранить одобрение первоначальной conversational версии, а принятую MR-версию amendment считать отдельным подтверждённым источником расширенного tasks.md.

Источники: `message:1` (запрос дефекта); `file:crates/agentgw/src/adoption.rs:440-503`; `file:openspec/changes/repository-mirrors/tasks.md:1-26` на `f79da2381d44669363a93003c5c854956b763248`; `requirement:REQ-AGENT-SDD-011` (authoritative Git sources pinned to repository and SHA).

## What changes

Разделить approval исходного proposal и provenance последующих amendments. Для исходного внутреннего proposal продолжать требовать approval точной пары intent/spec SHA и проверять включение approved commit в merge. Если change дополнен merged MR, который содержит полный актуальный `openspec/changes/<slug>/tasks.md`, подтверждённый snapshot этого amendment должен иметь приоритет для adoption задач; для текущего change это snapshot `f79da238…`. Adoption должна сверить сохранённый tasks.md с файлом на выбранном SHA и сохранить его pin и MR provenance в identity. Изменение tasks.md после этого принятого snapshot остаётся `source_out_of_sync`, пока новый merged amendment не станет источником. Не создавать synthetic conversation approvals и не менять статусы или состав уже выполненных задач.

## Impact

Затрагивает выбор adoption fence в `crates/agentgw/src/adoption.rs`, общие REST/MCP вызовы adoption и OpenSpec capability `external-proposal-adoption`. Внутренний approval исходного proposal остаётся обязательным и неизменным; merged amendment признаётся отдельным подтверждённым Git-источником.