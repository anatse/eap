# Срез 2.1: долговечная диагностика managed start

Задача: `7484030a-eba9-4e96-b48a-4bc87c3609be`. Run: `3a32b329-17d0-48b1-afad-19b2b52488ef`, GPT-6. Repository change: `50bc71f0-e16b-45ca-ab41-8c589cae7971`. Контракт: D1, REQ-MAR-001; UI и общий projection относятся к следующему срезу 2.2.

## Реализация

Факты `diagnostic` дополняют существующую историю task. Новый scheduler или lifecycle не вводится. Структура содержит code/stage, server-observed time, подтверждённый last progress либо null, retryable/next action, действительное retry time, operation/intent/retry/Run и сохранённые profile/deployment pins. Повтор одного факта не размножает историю.

Контроллер сообщает отказы catalogue/binding/selection, reserve/capacity/lease, чтения task, подготовки и сохранения Run, checkout/Secret/image, submit/lookup/worker start, callback и retry. Отказ claim после создания Run сохраняет его ID даже при неудачной компенсации. Unknown submit требует lookup; факт сам по себе не завершает Run. Отсутствие Run до selection failure не создаёт фиктивный Run. Ошибка сохранения самой диагностики не меняет dispatch ownership; старый backend с ответом 404 остаётся совместимым.

REST writer проверяет repo Write и принадлежность task/operation/Run. Run-scoped credential ограничен своим Run. Сведения о ручном или чужом Run не принимаются за managed operation. Поздний факт доказанной прежней operation остаётся связан со старым Run и не меняет новую попытку. Metadata читает timestamps и pins из БД. В запросе разрешены только typed code и проверяемые идентификаторы; сырые ответы сети, model text и credentials туда не входят.

429/provider wait записывается атомарно с существующей retry reservation; retry_at берётся из durable not_before. История существует до создания дочернего Run, содержит планируемый child ID и parent ID. Последний progress берётся из настоящих worker events, а не из возраста строки или controller status transition. Failed Job после подтверждённого progress отличается от отказа старта; успешный контейнер без terminal callback не объявляется успешным Run.

## Проверенная база

Первичный red получен на `3bc94e5cc8bae1df8985e73fdf143fd9c0830be0`. Во время реализации master прошёл через `bc0f75e0b837b6dc538f74a18533dee3d9a7ff55` к актуальному `b0db848d3cbf5cd2ec71cc3f530d68752ee5b7c2`. Через MCP рекурсивно сравнены деревья, прочитаны все 9 изменившихся путей. В одном из них master менял retry/breaker поведение и тесты; эти свежие правки сохранены, диагностика наложена отдельно. Перед повторным тестом найден и исправлен move ошибки Rust для operation key. Локальный validation snapshot не публикуется и не выдаётся за remote commit.

Собственные изменения перенесены поверх актуального master. Новая миграция получила номер `0210`, потому что `0209` уже занят линией Claude. Миграции `0206`, `0208` и Claude `0209` сохранены. Исходные незакоммиченные файлы основного checkout не изменялись.

## Red и green настоящих артефактов

Red dispatcher: `missing_catalog_persists_a_pre_run_diagnostic` исполнил настоящий dispatch_managed_plan; ожидался POST диагностики, фактически список запросов был `[]`. Red REST: `start_diagnostics_are_durable_before_a_run_and_bound_to_the_task` исполнил настоящий router с disposable PostgreSQL; фактически 404, ожидался 204.

После переноса на закреплённый master выполнены:

| Проверка | Команда | Результат |
| --- | --- | --- |
| Controller, включая реальные HTTP и kube-client пути | `cargo test -p agent-controller --lib -- --nocapture` | 89 passed |
| Intent/retry REST и metadata с disposable БД на master `b0db848d…` | `cargo test -p server managed_job_intents -- --nocapture` | 66 passed |
| Task history, operation binding, late fact и миграция | `cargo test -p metadata agent_task_event -- --nocapture` | 2 passed |
| Регистрация changelog | `cargo test -p test-support migration_registration_tests::every_changelog_on_disk_is_registered_exactly_once_in_changelog_master_xml -- --nocapture` | 1 passed |
| Lint затронутых metadata/controller targets | `cargo clippy -p agent-controller -p metadata --all-targets -- -D warnings` | passed |
| Общий server lint | `cargo clippy -p server --bin server -- -D warnings` | failed: 12 ошибок в нетронутых model_catalog.rs, model_catalog_import.rs, oci_registry.rs |
| Форматирование всего workspace | `cargo fmt --all -- --check` | failed: formatter показывает широкие существующие различия в нетронутых файлах; массовый формат не применялся |
| Чистота diff | `git diff --check` | passed |

Проверки использовали Rust 1.99.0, GCC/G++ напрямую, `CARGO_BUILD_JOBS=4`; sandbox не разрешал ccache и соединение с тестовой БД, поэтому сетевые тесты исполнялись с разрешённой эскалацией. Рабочий runtime не запускался, не останавливался и не перезапускался. Сырые логи сохранены в `.verification` изолированной копии; секреты из конфигурации не публикуются.

Матрица настоящего dispatcher проходит no-profile, reserve failure, 429 admission refusal, Secret refusal, definite Job rejection и unknown submit. Отдельный kube-client тест наблюдает pending/failed Job через локальный HTTP Kubernetes API стенд. Проверка lost-submit response исполняет production submit_managed_once: повтор сначала делает lookup и не повторяет принятый side effect. Это disposable API стенды, а не прогоны production-кластера.

Metadata проверяет привязку фактов к operation/Run, запрет чужой task/Run, unknown без перехода created в failed, подтверждённый progress, поздний факт старого поколения и отсутствие замены нового Run. Реальный rollback SQL из `0210` сохраняет диагностические строки, допускает старый writer, а повторный forward снова допускает новые факты. Старые читатели сохраняют строковый kind.

Controller (89), metadata (2), migration registration (1) и clippy controller/metadata прошли на предыдущей обновлённой базе `bc0f75e0…`; controller/metadata файлы между ней и master `b0db848d…` не менялись. Серверный набор повторён на актуальном master и прошёл (66). Восемь файлов реализации заморожены по Git blob IDs после повторного прогона; перед публикацией сравню их с деревом итогового commit.

## Пределы доказательства

Полный `agent/validate`, живой managed Run и UI среза 2.2 этим локальным прогоном не объявляются зелёными. Срез 4.47 не возобновлялся. Результат CI на точном опубликованном SHA, REST mergeability и конечные task/Run statuses записываются отдельно в decision record.

Read-only проверка containerd обнаружила validation manifest `sha256:13b5bdb0ecfac7f92a0f9f519abddb52a3cd40e471ae735ed4227fa4d60e1673`, config `sha256:dfbde76b7eab8c2e634c32f475ed371fab3d02f6f5f98cdecb4b800b3e2682ed`, created `2026-09-21T09:57:55.685870312Z`. Его конфигурация содержит CARGO_HOME/RUSTUP_HOME, но не HOME/npm/Playwright cache settings из нового Dockerfile.validation. Изменение Dockerfile в Git не выдаётся за пересобранный образ.
