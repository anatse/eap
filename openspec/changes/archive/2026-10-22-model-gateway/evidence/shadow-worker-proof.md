# Сквозное доказательство shadow без стенда

## Что исполняется

Тест `real_worker_gateway_shadow_ledger_match_mismatch_legacy_and_enforce_boundary`
в `apps/server/src/tests/model_gateway_shadow_worker_tests.rs` использует общую
ephemeral PostgreSQL через существующий `quota_fixture`, настоящий `build_app`
(REST admission и MCP report), `model_gateway::router` на отдельном TCP-сокете
и существующий SSE stub `scripted_model` с usage 31/5.

В отдельном тестовом процессе agent-worker вызывается настоящий
`Worker::managed_model_turn` через `worker_shadow_driver.rs`. Реальные адаптер,
MCP bridge, run grant и путь admit/report сохраняются. Используется существующий
`worker_talking_to`; реализации worker, ledger и gateway не копируются.
Отдельный Cargo target для дочернего процесса устраняет конфликт блокировок
сборки. Схема БД, production gateway и зависимости не изменены; существующая
dev-зависимость server → model-gateway разрешена `lint-deps`.

Фикстура использует поддерживаемого gateway провайдера без ключа, чтобы не
поднимать Vault. Это не проверка извлечения секрета провайдера.

## Проверенные случаи

| Случай | Ledger | Наблюдение gateway |
|---|---|---|
| Shadow, обычный worker | Ровно одна строка, 31/5 | `match`, observed 31/5, worker 31/5 |
| Shadow, искажённый report | Ровно одна строка, 31/7 | `mismatch`, observed 31/5, worker 31/7 |
| Shadow, удалены оба заголовка | Ровно одна строка, 31/5 | `not_comparable`, observed 31/5, worker NULL |
| Enforce, тот же worker до 4.3 | Ровно одна строка от worker | 409 `request_key_already_admitted`, провайдер не вызван, наблюдений нет |

Искажение report выполняет транспортный middleware перед настоящим MCP
handler: меняется output_tokens в отчёте, созданном worker. Ledger руками не
правится. В legacy-сценарии middleware удаляет заголовки перед настоящим
gateway. В остальных случаях захватываются реальный request key и origin;
ключ совпадает в admission, report, HTTP-заголовке и ledger.

## Увиденное красное

Каждая мутация запускалась detached; у дочерних процессов отдельная группа,
таймаут завершает всю группу. Исходники сохранены в бэкап, после каждой
мутации восстановлены с `cmp`, после серии выполнен `touch` исходников.

| Мутация production-кода | Наблюдаемое падение |
|---|---|
| Gateway выполняет admission в shadow | Настоящий worker получает 409 `request_key_already_admitted` |
| Worker не отправляет X-Request-Key | Захваченный key равен None вместо ключа admission/ledger |
| Сверка gateway всегда возвращает match | В mismatch-сценарии получен match вместо mismatch |
| lint-truncated игнорирует найденные маркеры | Настоящий CLI принимает повреждённый tracked ru.json; интеграционный тест падает |

Все четыре корректных красных прогона завершились с кодом 101. Первые попытки
с общим Cargo target завершались таймаутами/блокировкой сборки и доказательством
не считаются. После разделения target три обязательные мутации дали именно
ошибки утверждений, затем восстановленный сквозной тест прошёл.

## Дополнительная защита от обрезанного вывода

`xtask lint-truncated` проверяет tracked файлы рабочего дерева через git grep,
исключая каталоги evidence на любой глубине. Настоящий CLI проверен в
временном git workspace: оба маркера отвергаются, evidence и untracked файлы
не мешают, исправленный рабочий файл принимается до staging. Проверка
подключена в `make lint`.

## Границы доказательства

Не проверены Kubernetes Job, полный жизненный цикл worker, живой стенд,
Vault, TLS и две реплики gateway в кластере. Enforce со старым admit/report
остается известным ограничением до 4.3; тест фиксирует 409 и не исправляет его.
Задача 2.3 остаётся у пользователя.

## Команды и результаты

Проверенная основа: master `c47276092afdc3aaf716f7e405248f8a2d433dfd`.
Для сборок использовался общий внешний `--target-dir`; вложенный worker
автоматически использует отдельный подкаталог.

- `cargo test -p server --bin server real_worker_gateway_shadow_ledger -- --nocapture`:
  1 passed, 0 failed; четыре сценария внутри одного теста.
- `cargo test -p xtask --test lint_truncated -- --nocapture`: 1 passed, 0 failed.
- `cargo clippy -p agent-controller -p model-gateway -p xtask --all-targets -- -D warnings`: код 0.
- `cargo run -p xtask -- lint-deps`: код 0, запрещённых зависимостей нет.
- `cargo run -p xtask -- lint-truncated`: код 0.
- `cargo check --workspace --all-targets`: код 0, предупреждение об
  `reserve_retry_paused` в неизменённом `managed_job_intents.rs:993`.
- `cargo clippy --workspace --all-targets -- -D warnings`: красное вне задачи.
  13 диагностик в неизменённых production-файлах сервера:
  dead_code (`managed_job_intents.rs:993`), result_large_err
  (`model_catalog.rs:805`), indexing_slicing (`model_catalog.rs:872–893`,
  `model_catalog_import.rs:212–213`), too_many_arguments (`oci_registry.rs:372`).
  Отдельная команда `cargo clippy -p server --bin server -- -D warnings`
  проверяет этот production-код без нового тестового модуля.

Полный workspace clippy не объявляется чистым. Эти production-файлы в данном
срезе не исправляются.
