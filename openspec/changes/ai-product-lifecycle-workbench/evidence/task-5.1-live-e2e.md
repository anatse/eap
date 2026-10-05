# Task 5.1: сквозное наблюдение Discovery/Delivery

## База и опубликованное определение

Проверенный платформой `master`: `5b8063363477cf78d1c5135ad04628b62bf85460` (merge commit; родители `d259b6fca9614f2b9cc8f7706238817b654f2388` и коммит задачи 4.1 `99deb6af98dfaca476852b2cf6c64bdbd3563d64`).

Живой REST `GET /repos/b55623ed-10b1-414b-8985-3f8da06df039/product-processes` вернул `ai-product-lifecycle`, `source_sha=5b8063363477cf78d1c5135ad04628b62bf85460`, `content_sha=bbd335c6d05a736d4aa0d209b6e48483faf15ab4c05de05f7676deac43d0056d`.

## Durable execution и связанные задачи

- Repository change: `e583272c-eb69-4605-8faf-78b4829ed89a`.
- Реальный execution: `42ea632a-2ea2-4301-9044-9156201361d8`; версия определения закреплена по обоим SHA выше.
- Связаны завершённые задачи 3.3 (`cfc601da-7ec8-4ef9-86ea-081de72b380f`) и 4.1 (`35262669-ffc0-435f-824f-5cb32a79d073`). Их Luna runs: `68fb885b-321f-471e-b0b3-30cb03f7a2bf` и `4ac0fdf5-9575-4771-b173-e6861814b29d`; в истории также видны неуспешные предыдущие попытки `5955657c-6528-45c7-a72d-62408c07f7a8` и `efb091ec-7bbf-4343-8ec7-cc6f3a3020b8`.
- Run текущей задачи 5.1: `9f97b151-4093-4ce5-8653-412f671182a2`.

## Focused red/green и check на точном SHA

На точном master SHA выполнена команда `cargo test --offline -p server product_process_ -- --nocapture` с Cargo cache, target и TMPDIR внутри worktree. Результат: `5 passed; 0 failed`. Проверены реальный Git importer и process YAML, REST/MCP проекция, version-pinned запуск, авторизация чужого пользователя/repo, stale revision и retry без повторного dispatch.

Green зарегистрирован платформой как check `dd15aef5-0af8-4823-9129-d570c0e55ca8`, контекст `luna/task-5.1-product-process-integration`, SHA `5b8063363477cf78d1c5135ad04628b62bf85460`.

Поведенческие red/green на реальных маршрутах и PostgreSQL сохранены в `task-4.1-command-authorization.md` и `task-3.3-review-rework.md`: первая запись фиксирует отказ ACL после снятия серверной проверки и восстановление 403/404/409/idempotency; вторая — отказ до синхронизации review и историю `changes_requested`/возврата после исправления.

## Живой браузер и команды execution

Playwright прошёл реальный Keycloak login `demo`; REST process definition, change view и список executions ответили HTTP 200. В браузере открыт реальный `/repos/b55623ed-10b1-414b-8985-3f8da06df039/changes/e583272c-eb69-4605-8faf-78b4829ed89a/view`. Просмотрщик показал pinned definition, execution ID, задачи 3.3/4.1, связанные runs, MR/checks и блокеры. Текстовое наблюдение REST/UI сохранено рядом в `task-5.1-browser-observation.json`; screenshot снят в `.worktrees/ai-product-lifecycle-5-1/.cache/browser-observation.jpg`.

На том же durable execution наблюдались и сохранились в истории переходы:

- `active → pausing` (revision 0→1), затем browser REST pause-confirmation вернул `200 confirmed=true`, execution стал `paused` (revision 2).
- `paused → active` командой resume с ожидаемой revision 2 (revision 3).
- `active → cancelling` командой cancel с ожидаемой revision 3 (revision 4), затем browser REST cancellation-confirmation вернул `200 confirmed=true`, execution стал `cancelled`.

## Неразрешённые acceptance gates

Этот прогон не даёт оснований закрыть задачу 5.1 как полный Discovery/Delivery acceptance:

- `discovery_results` пуст; у change нет conversation event с закреплёнными intent/spec SHA.
- Delivery specification остаётся `not_started`: нет approved specification execution plan.
- Проекция checks сообщила об одном неуспешном check в истории change; Dev evidence отсутствует (`no Dev verification exists for this change`). Фактическая развёрнутая Dev version неизвестна.
- Review и acceptance в execution остаются `unknown`; приёмка не выполнялась.

Поэтому задача и Run должны завершиться как незавершённые, а не как успешное выполнение 5.1. Предыдущие integration red/green и текущая browser evidence подтверждают отдельные механизмы, но не заменяют отсутствующие реальные Discovery result, approved plan и Dev deployment.

## Дополнительные ссылки

- `task-4.1-command-authorization.md`
- `task-3.3-review-rework.md`
- `task-3.2.md`
