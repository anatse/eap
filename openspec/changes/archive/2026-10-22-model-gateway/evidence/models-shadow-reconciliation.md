# Срез A: сверка shadow на странице Models

## Артефакты и границы

`apps/server/src/model_gateway_observations.rs` читает существующую таблицу
миграции 0213. Новых таблиц и миграций нет. Два GET-маршрута:

- `/model-catalog/{id}/gateway-observations` — все наблюдения deployment;
- `/repos/{id}/agent-runs/{run_id}/gateway-observations` — наблюдения одного
  run по всем его deployments в той же организации.

Оба маршрута используют `authenticate` и `model_catalog::require_admin`,
то есть те же права организации, что чтение каталога. Run дополнительно
проверяется через `agent_runs::get_owned`. SQL проверяет организацию
репозитория run и организацию deployment, включая несогласованные записи.
Ledger и наблюдения не изменяются. Отказы авторизации аудируются существующим
механизмом каталога.

Один SQL-снимок возвращает пять отдельных счётчиков всех сохранённых
наблюдений и до 20 последних mismatch/worker_not_reported (observed_at DESC,
id DESC). Ответ содержит числа входа и выхода gateway и worker, включая NULL;
pending и not_comparable не превращаются в match. Контракт находится в
настоящем `apps/server/openapi.yaml`.

На настоящей странице Models включён `GatewayObservations`: отдельные
счётчики, таблица проблемных наблюдений, переход к сверке всего выбранного
run, возврат к deployment и обновление. Отсутствующие числа — «—», ошибка
загрузки — отдельное сообщение без выдуманных нулей. Добавлены ru/en.

## Доказательство на настоящих артефактах

Тест `gateway_observations_are_scoped_counted_and_bounded_with_catalog_permissions`
вызывает настоящий роутер сервера с общей ephemeral PostgreSQL и действующей
миграцией. Переиспользованы quota_fixture, seed_deployment, seed_run,
authenticated_as, bind_and_invalidate и HTTP-хелперы.

Фикстуры содержат все пять статусов с разным количеством строк; отдельный
run того же deployment; чужую организацию и намеренно несогласованные пары
run/deployment из разных организаций. Проверены 401/403/404, все счётчики,
оба набора usage, пустые счётчики, сортировка и ограничение 20 без ограничения
счётчиков. Контрактный хелпер читает именно openapi.yaml и сопоставляет ссылки,
обязательные поля, типы, nullable и перечисление статусов с настоящим ответом.

`web/e2e/model_gateway_observations.spec.ts` загружает настоящую страницу
Models в Chromium. HTTP-ответы — фикстуры; UI не копируется. Обе локали
проверяют пять счётчиков, gateway 31/5 против worker 30/7, отсутствие отчёта,
выбор run и возврат, ошибку 403 без счётчиков и восстановление по обновлению.
Использован отдельный Vite на 5185; общий web/runtime не перезапускался.

Первоначальные ошибки окружения (разделяемый каталог поискового индекса
двух AppState и API base изолированного Vite) исправлены в тестовой оснастке.
Они не считаются мутационным доказательством.

## Увиденное красное

| Мутация настоящего артефакта | Наблюдаемое падение |
|---|---|
| Убрана SQL-проверка организации run и deployment | mismatch = 3 вместо 2: видна чужая строка |
| match и mismatch склеены в счётчике mismatch | mismatch = 3 вместо 2 при неизменных пяти отдельных ожиданиях |
| OpenAPI 200 ссылается на Counts вместо Report | Ссылка реального YAML не соответствует контрактному ожиданию |
| UI показывает match вместо каждого счётчика | Chromium получает 1 вместо ожидаемых 2 для mismatch |

Три серверных мутации завершились кодом 101, UI-мутация — кодом 1.
Скрипт запущен detached; каждый дочерний процесс — в отдельной группе,
таймаут 300 с завершает всю группу. Таймаутов не было. После каждого
шага файлы восстановлены из бэкапа, `cmp` прошёл; после серии выполнен
`touch` Rust, YAML, UI и серверного теста. Восстановленные тесты API/OpenAPI
и обеих локалей браузера прошли повторно.

Дополнительно: новый UI и e2e проходят `oxlint --deny-warnings`, `tsc -b`
завершился кодом 0. Более широкий oxlint показал четыре существующих
`only-export-components` в неизменённых экспортируемых функциях OrgModelsPage;
новые component/e2e-файлы предупреждений не дают.

## Что не доказано

Живой сервер стенда с новой страницей, реальные накопленные наблюдения
стенда и полный browser → новый server → PostgreSQL путь одним процессом
не проверялись. Проверены отдельно настоящий сервер с БД и настоящая
страница с HTTP-фикстурами. Чтение уже сохранённой сверки не проверяет заново
алгоритм сравнения gateway; его сквозной тест и lint-truncated уже были
слиты ранее (срез C).

Worker, controller и cutover S4 не менялись. Срез B конфигурации сервера
предлагается независимым MR.

При проверке `--all-targets` найден `type_complexity` в моём ранее слитом
`model_gateway_shadow_worker_tests.rs`. Вместо подавления добавлен локальный
`WorkerLedgerRow`; это единственная правка существующего среза C, без изменения
SQL и поведения. При обновлении основы сохранены новые сценарии C из master:
пять случаев (match, mismatch, legacy, прежний worker в enforce и новый worker
в enforce). Повторный сквозной тест прошёл: 1 passed, 0 failed.
Поведение worker и controller не менялось.

## Финальные проверки

Основа публикации: снимок master `2873b02b3cdf673ec3524baff3be3bab4e69125c`,
уже со слитыми изменениями S4, включая 4.3. Изменения worker/controller
не переигрывались и не редактировались.

- `cargo test -p server --bin server gateway_observations -- --nocapture`:
  1 passed, 0 failed.
- `cargo test -p server --bin server openapi_contract -- --nocapture`:
  2 passed, 0 failed.
- `cargo test -p server --bin server real_worker_gateway_shadow_ledger -- --nocapture`:
  1 passed, 0 failed.
- Chromium: 2 passed, ru/en; TypeScript `tsc -b`: код 0.
- `xtask lint-deps` и `xtask lint-truncated`: код 0.
- `cargo check --workspace --all-targets`: код 0 с существующим
  предупреждением `reserve_retry_paused` в `managed_job_intents.rs:993`.
- `cargo clippy -p server --all-targets -- -D warnings`: код 101.
  У production bin 13 известных ошибок (`managed_job_intents.rs`,
  `model_catalog.rs`, `model_catalog_import.rs`, `oci_registry.rs`).
  У test target 61 ошибка в неизменённых файлах, включая встроенные тесты
  `model_catalog_import.rs`, `oci_registry.rs` и `tests/product_process_tests.rs`.
  В новых Rust-файлах A диагностик нет. Прежний type_complexity в тесте C
  устранён, но в обновлённом S4 появился запрещённый unreachable!
  (`model_gateway_shadow_worker_tests.rs:158`); эта строка cutover не менялась. Общий clippy
  не объявляется чистым; подавлений для обхода этих ошибок не добавлено.

Известное красное вне задачи: также плавающий `cargo test -p metadata` на
общей БД и `web/e2e/model_catalog.spec.ts` «a check the budget refused…».
Эти две проверки в данном срезе не перезапускались. Исправление этих сбоев
не заявляется.
