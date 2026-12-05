# Срез 2.2: результаты Discovery

Модель: Luna — явный выбор пользователя, несмотря на Sonnet в adopted task.
Task: `96978508-ae80-42a7-bbc7-2426ade7f316`. Agent Run:
`24ad8375-b9a4-4f9d-a533-0230f8822c57`. Архитектурный вариант A выбран
пользователем: отдельная типизированная запись с проверяемыми ссылками.

## Focused red/green

Тест `discovery_result_route_links_real_git_and_conversation_sources` читает
`openspec/processes/ai-product-lifecycle.yaml`, импортирует его через реальный
Git push и `spec_import::import` (вызов parser/validator выполняет importer),
создаёт version-pinned execution, Git research blob и запись `conversation_event`.
Затем он проходит REST-запись и чтение результата.

- Red: `cargo test -p server discovery_result_route_links_real_git_and_conversation_sources -- --nocapture` завершился падением assertion: POST Discovery result получил `404 repository not found` вместо `201`; importer и запуск execution до запроса прошли. Это показало отсутствие поведения, а не ошибку сборки.
- Green: тот же focused тест прошёл (`1 passed`). Он проверил точные Git SHA/path, `conversation_session.intent_sha/spec_sha`, событие, проекцию результата в execution, `400` для отсутствующего blob и несовпадающей версии беседы, `discovery_rejected` на отрицательной гипотезе и `409` для последующей записи.

## Дополнительные проверки

- `cargo test -p server product_process_ -- --nocapture`: `3 passed`; сохранились реальные importer, REST-проекция и idempotent/version-pinned start/MCP проверки.
- `cd web && npm run build`: TypeScript и production build успешны. Vite вывел существующее предупреждение о крупных чанках.

Тесты запускались с `CARGO_HOME`, `CARGO_TARGET_DIR`, `TMPDIR` и ONNX runtime cache внутри `.worktrees/ai-product-lifecycle-workbench-2-2-luna-20261004`. Сначала sandbox запретил подключение к локальной dev PostgreSQL; focused и регрессионные прогоны выполнены с доступом к уже работающей БД. Runtime не перезапускался.

## Реализация и границы

Discovery хранится отдельными append-only typed records под execution. Запись
проверяет Git blob в commit, событие и pinned intent/spec беседы, либо Dev
verification, связанный с тем же repository change. Список execution включает
эти записи; просмотрщик ведёт к существующим Git, Conversation и Dev evidence
страницам. Отрицательный `validated_hypothesis` оставляет причину и завершает
execution в Discovery. Workflow engine, визуальный редактор и соседние задачи
не добавлялись.

Decision A записан в `design.md`. Новых требований нет; существующие
REQ-PLW-003/004 соблюдены.
