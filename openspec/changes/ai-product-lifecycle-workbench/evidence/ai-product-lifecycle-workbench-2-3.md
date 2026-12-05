# Доказательство среза 2.3

Задача 2.3 связывает просмотрщик Delivery с существующими объектами, сохраняя
опубликованную версию процесса и не создавая универсальный исполнитель.
Решение о durable visits и синхронной фиксации в исходной записи описано в
`design.md`, раздел «Посещения этапов Delivery». Исполнитель — Luna по явному
выбору пользователя.

## Red

Focused-тест читает настоящий `openspec/processes/ai-product-lifecycle.yaml`,
импортирует его через настоящий Git importer, запускает execution через REST и
сверяет REST/MCP-проекции. Перед исправлением он падал на отсутствии
`delivery_stages` в REST: `REST should include persisted Delivery stages`.

Первый build не был красным доказательством: одна попытка остановилась на
недоступном `ccache`, другая — на запрете sandbox подключиться к локальной
PostgreSQL. Тест повторён после разрешения доступа к локальной БД и показал
именно продуктовый провал. Промежуточная команда с `--exact` собрала код, но
не выбрала тест (0 тестов); она не засчитана как red или green.

## Green и проверяемые факты

Команда `cargo test -p server product_process_ -- --nocapture` прошла: 4 теста,
0 ошибок. Новый тест использует импортированный Git-документ, REST/MCP и реальные
таблицы текущих адаптеров. Он проверяет все 7 Delivery stages, связь попытки с
родительским run, checkpoint, provenance SHA, check на том же SHA, желаемую и
фактическую Dev-версию. Завершённые coding attempts без связанного MR остаются
`unknown`, а не зелёными. Изменения исходных записей добавляют durable visits;
повторное чтение REST/MCP не меняет их число. Отдельная проверка idempotent
retry подтверждает, что повтор POST возвращает те же 7 stages.

`npm run build` в `web/` прошёл (TypeScript и Vite). Playwright в отдельном
Vite-процессе worktree прошёл: viewer раскрыл coding stage, run link,
checkpoint и durable visit из API-контракта. Backend-тест выше отдельно
проверяет те же поля на настоящих импортированных данных. `git diff --check` прошёл.
Сборка сообщает о существующем крупном chunk. Серверная компиляция сообщает о
8 предупреждениях `dead_code` в несвязанных модулях
`model_verify`, `managed_job_intents`, `rework` и `spec_import`.

`cargo fmt --all -- --check` не прошёл: установленный rustfmt предлагает
массовое форматирование уже существующих файлов по всему workspace. Эти
несвязанные изменения не применялись. `npm ci` потребовал сетевого разрешения
после `EAI_AGAIN` sandbox; после разрешения зависимости установились. Кеши,
`target`, `TMPDIR` и временные Git-репозитории находились внутри worktree.

## Границы

Просмотрщик показывает stage states, историю посещений и ссылки на task, run,
checkpoint, commit, MR, check URL и Dev evidence. Decisions, clarification,
review, acceptance и команды pause/resume/cancel остаются в зависимых задачах;
редактор определения остаётся V2. Новая публикация не меняет pinned definition
уже запущенного execution.
