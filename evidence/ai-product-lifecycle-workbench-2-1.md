# Evidence: AI product lifecycle workbench, task 2.1

## Основание

Срез выполнен по принятой задаче 2.1 (`b5da3e48-cd0d-4c97-b1eb-9d4249e22bb1`) для принятого change `e583272c-eb69-4605-8faf-78b4829ed89a`. Фактический master платформы до изменений: `51ee84577e02fd1369fa00e7a61b0340cc7728e5`. Agent Run: `72d655cc-179e-4601-88e5-a63a972d9665`, модель Luna по явному выбору пользователя.

## Изменение

Добавлена durable запись запуска для существующего `repository_change`. Она хранит SHA Git-версии, hash содержимого, валидированный JSON-документ, начальный этап и ключ идемпотентности. Транзакционный store возвращает прежнюю запись при повторе ключа; новая публикация используется только новым ключом. REST и MCP предоставляют запуск и просмотр записей, а страница change показывает определения и версии уже созданных запусков. Реализация опирается на существующий OpenSpec importer и проекцию, без нового workflow engine.

Ключевые места: [`0177-product-process-execution.sql`](../db/changelogs/0177-product-process-execution.sql), [`SpecStore`](../crates/spec/src/store.rs), [REST routes](../apps/server/src/main.rs), [MCP tools](../crates/agentgw/src/lib.rs), [change viewer](../web/src/pages/RepoChangeViewPage.tsx).

## Реальный артефакт и red/green

Focused тест включает checked-in `openspec/processes/ai-product-lifecycle.yaml`, создаёт настоящий Git commit, запускает production `spec_import::import`, затем проверяет REST и MCP. Он публикует изменённую версию тем же importer-ом и доказывает, что retry сохраняет исходные SHA, а новый ключ получает новую версию. Отдельный importer test также проверяет проекцию того же документа через Git: `spec_import::tests::pushing_the_checked_in_product_process_projects_the_real_document`.

Red получен на финальной фикстуре с настоящим импортом YAML: при временно отключённом новом REST route тест упал с `404` вместо `201` (`the real process document should start for its repository change`). После возврата route та же команда прошла:

```text
cargo test -p server --bin server product_process_start_is_idempotent_and_keeps_the_published_version -- --nocapture
1 passed; 0 failed
```

Также прошёл importer test: `1 passed; 0 failed`.

## Остальные проверки

- `npm run build` — успешно; TypeScript и Vite production build завершились.
- `npx tsc -b --pretty false` — успешно.
- `npm run lint` — успешно; остались пять существующих fast-refresh warnings в `CheckRunsPanel.tsx` и `OrgModelsPage.tsx`.
- Playwright `product_process_executions.spec.ts` на отдельном Vite из worktree (`127.0.0.1:5174`) — `1 passed`. Общий Vite на `5173` остался нетронут.
- `git diff --check` — успешно.
- `cargo fmt --all -- --check` — не прошёл из-за форматных изменений rustfmt в большом числе нетронутых файлов workspace; эти файлы не форматировались и не изменялись.

## Граница среза

Запуск создаёт durable version-pinned запись на `entry_stage`; adapter dispatch и переходы этапов сюда не входят. Pause/resume/cancel, Discovery results, Delivery projection и coding-chain orchestration остаются в зависимых задачах 2.2–4.1. Согласования и acceptance продолжают работать на существующих страницах и этим срезом не подменяются.
