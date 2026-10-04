# Срез 1.1: контракт и Git-проекция

## Основание

- Базовый master платформы: `530844593f73f536241fd3ee4318ed6cc315405e`.
- Изменение: `ai-product-lifecycle-workbench`; принятая постановка — MR `18c8df5e-0096-4550-b62b-307c63149ba8`.
- Задача: `da17d047-3fe9-432d-ab49-3dc34fd9c8b4`, 1.1. Зависимостей нет.
- Agent Run: `1f2ff2c2-4680-468d-8a41-0d1e0f95ba4f`, модель Luna.
- Использованы D1–D6 из принятого `design.md`. Новых требований и архитектурных решений срез не добавляет.

## Изменение

Документ `openspec/processes/ai-product-lifecycle.yaml` описывает девять этапов Discovery/Delivery. `crates/spec` декодирует YAML в строгий типизированный контракт и одним валидатором проверяет schema version, slug, роли из существующего `metadata::Role`, конечные adapter/gate/condition, уникальные ID, ссылки, достижимость, прямой DAG и явное решение человека для rework. Валидный документ получает SHA-256 содержимого.

Импорт OpenSpec читает настоящие YAML-файлы из Git commit, валидирует весь набор до проекции и сохраняет текущую проекцию с Git SHA и хешем документа. Ошибка разбора сохраняет последнюю хорошую проекцию. SQL миграция создаёт таблицу проекции. Это только контракт и проекция определения: просмотрщик и execution остаются последующим задачам.

## Focused red/green

- Red проекции: до реализации проектора focused тест `pushing_the_checked_in_product_process_projects_the_real_document` упал на `the actual Git document must be projected`. Тест использовал checked-in YAML, настоящий Git importer и Postgres.
- Red валидатора: временное отключение вызова `validate_product_process` дало 2 падения parser tests: неизвестная роль принималась, а некорректный граф вместо ошибки разбора приводил к panic в тесте.
- Green parser: `cargo test -p spec product_process::tests -- --nocapture` — 3 passed, 0 failed. Тесты читают настоящий `openspec/processes/ai-product-lifecycle.yaml`; варианты с неизвестными role/gate, циклом и недостижимой стадией отвергаются.
- Green importer: `cargo test -p server spec_import::tests -- --nocapture` — 12 passed, 0 failed на локальном Postgres. Тест проверяет проекцию реального Git-документа и сохранение last-good при четырёх ошибочных вариантах.
- Green lint пакета: `cargo clippy -p spec --all-targets --no-deps -- -D warnings` — exit 0.
- `git diff --check` — exit 0.

## Ограничения проверок

- Первый повтор importer suite без повышения доступа завершился ошибкой среды: sandbox запретил подключение к `127.0.0.1:5432` (`Operation not permitted`). Повтор с разрешённым доступом к уже работающему Postgres прошёл. Shared runtime не перезапускался.
- `cargo fmt --all -- --check` выявил существующий широкий форматный drift репозитория; массовое форматирование остановлено, чтобы не менять несвязанные файлы. Новый Rust-модуль отформатирован отдельно через `rustfmt --edition 2024`.
- `cargo clippy -p spec -p server --all-targets -- -D warnings` упал на существующих предупреждениях `crates/metadata`. `cargo clippy -p server --all-targets --no-deps -- -D warnings` также упал на многочисленных существующих предупреждениях server test targets. Пакет `spec` с `-D warnings` проходит.
- UI, запуск процесса, команды execution и полный V1 не входят в задачу 1.1 и не проверялись.

## Воспроизведение

Команды выполнялись в отдельном worktree; `CARGO_HOME`, `CARGO_TARGET_DIR`, `TMPDIR`, `CCACHE_DIR` и `SCCACHE_DIR` указывали внутрь него. Для importer suite использовался уже запущенный Postgres.

```sh
env CARGO_HOME="$PWD/.cargo-home" CARGO_TARGET_DIR="$PWD/.target" TMPDIR="$PWD/.tmp" cargo test -p spec product_process::tests -- --nocapture
env CARGO_HOME="$PWD/.cargo-home" CARGO_TARGET_DIR="$PWD/.target" TMPDIR="$PWD/.tmp" cargo clippy -p spec --all-targets --no-deps -- -D warnings
env CARGO_HOME="$PWD/.cargo-home" CARGO_TARGET_DIR="$PWD/.target" TMPDIR="$PWD/.tmp" cargo test -p server spec_import::tests -- --nocapture
git diff --check
```
