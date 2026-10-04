# Срез 1.2: просмотрщик опубликованного определения

## Основание

- Базовый master платформы: `6371cb19c4c030de2963cd2098f14262b5e67923`.
- Принятое изменение: `ai-product-lifecycle-workbench`, `REQ-PLW-001`, `REQ-PLW-004`.
- Задача: `098cfd93-ce30-4b3b-a340-642798f5a276`, 1.2; зависимость 1.1 завершена.
- Agent Run: `81113f4e-72c6-400d-af5a-5ccd10e891c2`, Luna.
- Границы: просмотр только Git-проекции определения. Execution viewer, запуск и команды остаются отдельными задачами. Согласования и review открываются на существующих страницах. Редактор не добавлен.

## Изменение

Добавлен авторизованный `GET /repos/{id}/product-processes`. Он читает `SpecStore` projection; запрос не перечитывает Git. Ответ содержит документ и его slug, schema version, commit SHA и content hash. Хранилищный тип сериализуется для REST.

Новая страница показывает опубликованную версию, Discovery/Delivery, все поля этапов и переходов, условия, роли, gates и входные/выходные артефакты. Связанные этапы ведут к существующим страницам диалогов, спецификаций, задач и merge requests. Представление остаётся текстовым и доступным с клавиатуры.

Маршрут и роли взяты из существующего repo REST слоя и импортированной OpenSpec projection. Универсальный workflow engine не добавлен. Архитектурная развилка не возникла.

## Focused red/green

- Red: `product_process_read_route_returns_a_real_validated_git_definition` прочитал checked-in `openspec/processes/ai-product-lifecycle.yaml`, вызвал `spec::parse_product_process`, подготовил projection и вызвал HTTP route. До реализации route тест упал: HTTP 404 вместо 200 (`repository not found`).
- Green: тот же тест прошёл после регистрации route и сериализации projection: 1 passed. Проверены slug, source SHA, 9 этапов, оба track и condition.
- Реальный importer: `spec_import::tests::pushing_the_checked_in_product_process_projects_the_real_document` отправил YAML через Git в реальный importer и проверил projection с commit SHA: 1 passed.
- Браузер: Chromium E2E показал версию, оба track, этапы, роль, переход и доступную клавиатуре ссылку. В этом UI-only тесте HTTP ответы замоканы; реальная Git/import/API связка проверена отдельными Rust integration tests.

## Остальные проверки

- `npm run build` — pass (`tsc -b` + Vite production build; Vite сообщил существующее предупреждение о крупных chunks).
- `oxlint` для изменённых frontend файлов — pass.
- `git diff --check` — pass.
- `cargo fmt --all --check` сообщает широкий форматный drift по несвязанным файлам workspace. Массовое форматирование не применялось.
- Первая попытка Rust tests без повышенного доступа заблокирована sandbox при подключении к локальному Postgres. Повтор разрешён к уже работающему Postgres; shared runtime не перезапускался.

## Воспроизведение

Все `TMPDIR`, Rust caches/target, Vite/Playwright output находятся в `.worktrees/ai-product-lifecycle-workbench-1-2`. Для UI прогона поднят отдельный Vite на `127.0.0.1:5174`; shared runtime не использовался.

```sh
env CARGO_HOME="$PWD/.cargo-home" CARGO_TARGET_DIR="$PWD/.target" TMPDIR="$PWD/.tmp" CCACHE_DIR="$PWD/.ccache" SCCACHE_DIR="$PWD/.sccache" CARGO_BUILD_JOBS=4 cargo test --offline -p server product_process_read_route_returns_a_real_validated_git_definition -- --nocapture
env CARGO_HOME="$PWD/.cargo-home" CARGO_TARGET_DIR="$PWD/.target" TMPDIR="$PWD/.tmp" CCACHE_DIR="$PWD/.ccache" SCCACHE_DIR="$PWD/.sccache" CARGO_BUILD_JOBS=4 cargo test --offline -p server pushing_the_checked_in_product_process_projects_the_real_document -- --nocapture
env TMPDIR="$PWD/.tmp" XDG_CACHE_HOME="$PWD/.cache" PLAYWRIGHT_BROWSERS_PATH=/home/tolik/.cache/ms-playwright ./web/node_modules/.bin/playwright test --config .tmp/product-processes.playwright.config.mjs
env TMPDIR="$PWD/.tmp" XDG_CACHE_HOME="$PWD/.cache" npm --prefix web run build
```
