# Why

Человек не может посмотреть логи сборок: значения приходят сырыми данными, JSON размером 50к и больше, и ошибку в нём не найти глазами (message:1). Это подтверждено контрактом результатов репозиторных задач: результат задачи сборки содержит repository, commit SHA, task id, runner, начало, окончание, статус, заключение и ограниченные логи (capability `repository-build-tasks`, REQ-RBT-005, подтверждено поиском по спецификациям: `repository-build-tasks/REQ-RBT-005 - Каждый результат MUST содержать repository, commit SHA, task id, runner, начало, окончание, статус, заключение и ограниченные логи`). Требование допускает «ограниченные логи», но не задаёт представление, поэтому ограничение не видно, а содержимое не разобрано.

Источник данных назван по коду, не по догадке, и развилки здесь больше нет (message:13, message:18). Тот же change, что создал результат, хранит его как check run: `crates/spec/src/task_result.rs` — модуль «Normalized repository task result … through `metadata::CheckRunRepository::upsert_check_run` (`(repo_id, sha, context)`, Postgres, durable)», и там объявлена структура результата: `pub struct RepositoryTaskResult { … pub logs: String, … }` вместе с пределом записи `pub const MAX_LOGS_BYTES: usize = 64 * 1024` («only the tail is kept, like `apps/agent-controller::worker::truncate`'s own evidence capture»). Настоящий маршрут чтения результата задачи сборки — `GET /repos/{id}/commits/{sha}/check-runs`: он назван таблицей маршрутов в заголовке модуля `apps/server/src/check_runs.rs` (`| GET /repos/{id}/commits/{sha}/check-runs | read on the repo |`). Ответ этого маршрута — `CheckRunResponse` с полем `pub details_json: serde_json::Value` (`apps/server/src/check_runs.rs`), в которое ложится сохранённый `details` записи (`crates/metadata/src/check_run.rs`, `pub struct CheckRun { … pub details: serde_json::Value, … }`). Сырой JSON размером 50к и больше — это `details_json` той записи, чей `context` принадлежит задаче сборки; само содержимое логов адресуется полем `logs` внутри `details_json`.

Ревью ранее отклонённого MR (message:11) указало: имя change бралось из подсказки про план выполнения git-спеки, а содержание целиком про консоль логов сборки. Change назван `build-log-console`, требования лежат под capability `repository-build-tasks`, префикс идентификаторов — `RBT`, номера выданы платформой (allocate_requirement_ids). Правки этого ревью: имя маршрута и поля прочитаны в коде и закреплены в design.md B2, требование о консоли проверяемо по этим именам (message:18), добавлен сценарий для лога короче предела (message:19), а выбор 200/800 объяснён в design.md B4.

# What changes

- Консоль логов сборки как отдельное раскрываемое представление на странице задачи сборки: записи, а не одна строка.
- Разбор лога на записи с уровнем и подсветкой: ошибка — красным, предупреждение — жёлтым, остальное — обычным (message:1).
- Ограничение ответа числом записей и правило отбрасывания середины с явными полями `omitted_records` и `truncated` (message:12), вместе со сценарием для лога короче предела (message:19).
- Источник данных с именем маршрута и поля: `GET /repos/{id}/commits/{sha}/check-runs`, поле `details_json`, внутри него `logs` (message:13, message:18).

# Impact

Затронутые capability: `repository-build-tasks` (новая дельта; существующие REQ-RBT-001…006 не меняются). Код: серверная выдача консоли поверх существующего маршрута `GET /repos/{id}/commits/{sha}/check-runs` (`apps/server/src/check_runs.rs`, `CheckRunResponse::details_json`) и страница задачи сборки во фронтенде. Документы: этот change. Зависимости от других change'ов: нет; опирается на уже принятую capability `repository-build-tasks` и на уже существующий check-run API (`crates/metadata/src/check_run.rs`, `P2-8`).

Развилки по имени маршрута и поля нет: они прочитаны в коде и названы выше, поэтому задача 1.1 опирается на реальный контракт, а соответствующее требование проверяемо по этим именам (message:18).
