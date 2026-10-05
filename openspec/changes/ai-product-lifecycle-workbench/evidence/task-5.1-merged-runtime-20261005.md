# Task 5.1: live прогон после merge и перезапуска

Дата наблюдения: 2026-10-05. Изменение: `ai-product-lifecycle-workbench`.

## Проверенная версия и execution

- Merge Request `ae7159f4-eabd-4967-8741-07025ac8f50c` имеет статус `merged`; его merge commit и текущий master — `004557d5dd648728f79b61db14f390fa30f53195`.
- Пользователь сообщил, что собрал и перезапустил runtime. Новый live execution `bcf92b96-6655-4fbd-8590-af596df864e7` закрепил `definition_sha=004557d5dd648728f79b61db14f390fa30f53195` и `content_sha=bbd335c6d05a736d4aa0d209b6e48483faf15ab4c05de05f7676deac43d0056d`.
- Execution активен, revision 3. Задача 5.1 (`4c96a95f-c10b-4ef2-9d13-e5f3ed5e1275`) связана с ним. Использован новый post-merge Run `c42c1b6a-a074-4586-b5b8-f404f43be89f`, Codex/GPT-6; предыдущий Run `509bb60e-855f-46fc-a2dc-ca4917684e17` платформа автоматически завершила после перехода его MR в terminal state.
- Получены два положительных Discovery результата: problem `8e3c5d1f-ce56-4f4c-9761-8afcd03e02cc` и hypothesis `383b68b7-73e4-4185-bcc7-957b462295be`. Они закреплены за intent blob `8ddc333e15efc07b25faa7bbe6bbc7f2aa8f0d17` и spec blob `65d2d9720711f964f577230e36928b499fee88d6`; каждый ссылается на Git evidence из master и на conversation event `91a58a92-d82b-40e4-9b2e-f4d2e0193493` в session `e6b89963-e233-48d7-b821-e35101ae915e`. Текст event помечен как agent-authored observation, а не слова пользователя.

## Delivery projection и управление execution

В живой проекции task plan показывает связанную задачу 5.1; coding показывает её MR/commit; checks завершились успешно. Точные SHA и состояния сохранены в JSON рядом. Delivery specification остаётся `not_started`: нет одобренного execution plan. Dev verification отсутствует, точная Dev version не подтверждена, review и acceptance имеют `unknown`.

На этом execution повторно проверены переходы: `active → pausing` revision 0→1, browser route pause-confirmation вернул HTTP 200 и перевёл его в `paused` revision 2, затем resume вернул `active` revision 3. Execution оставлен активным для последующих человеческих решений и Dev evidence.

REST routes `/product-processes`, `/changes/{change_id}/view` и `/product-process-executions` ответили HTTP 200. Реальная браузерная страница viewer открыта после Keycloak login; полный снимок: [task-5.1-merged-runtime-browser.png](task-5.1-merged-runtime-browser.png). Машиночитаемые сведения: [task-5.1-merged-runtime-20261005.json](task-5.1-merged-runtime-20261005.json).

## Ограничения и следующий gate

`get_backend_build_info` вернул `version=0.0.0`, `git_sha=unknown`, `built_at=unknown`, `schema_head=0114`. Поэтому наблюдение доказывает, что runtime импортировал определение процесса с merged master SHA и обслужил новые маршруты, но не доказывает SHA собранного backend binary или фактическую Dev deployment version.

Для завершения 5.1 нужны человеческое согласование утверждённой пары intent/spec и связанный approved specification execution plan, проверка фактической Dev version, Dev verification, решение review и human acceptance. Задача и checkbox остаются открытыми; к следующей задаче не переходили.
