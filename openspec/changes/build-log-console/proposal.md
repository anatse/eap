# Why

Человек не может посмотреть логи сборок: значения приходят сырыми данными, JSON размером 50к и больше, и ошибку в нём не найти глазами (message:1). Это подтверждено контрактом результатов репозиторных задач: результат задачи сборки содержит repository, commit SHA, task id, runner, начало, окончание, статус, заключение и ограниченные логи (capability `repository-build-tasks`, REQ-RBT-005, файл `openspec/changes/archive/2026-10-07-repository-native-build-tasks/specs/repository-build-tasks/spec.md`). Требование допускает «ограниченные логи», но не задаёт представление, поэтому ограничение не видно, а содержимое не разобрано.

Источник данных назван по коду, а не по догадке (message:13, message:18). Тот же change, что создал результат, хранит его как check run: `crates/spec/src/task_result.rs` пишет результат через `metadata::CheckRunRepository::upsert_check_run` (ключ `(repo_id, sha, context)`), и там же перечислены поля результата, включая `logs: String` с пределом `MAX_LOGS_BYTES = 64 * 1024`. Читается это существующим маршрутом check-run API: в `apps/server/src/check_runs.rs` таблица маршрутов в заголовке модуля называет `GET /repos/{id}/commits/{sha}/check-runs` (требует `read` на репозитории), а ответ этого маршрута — `CheckRunResponse` с полем `details_json` (`apps/server/src/check_runs.rs`), в которое ложится сохранённый `details` записи (`crates/metadata/src/check_run.rs`, `pub details: serde_json::Value`). Сырой JSON размером 50к и больше — это `details_json` того check run, чей `context` принадлежит задаче сборки; само содержимое логов адресуется полем `logs` внутри `details_json`.

Ревью ранее отклонённого MR (message:11) указало: имя change бралось из подсказки про план выполнения git-спеки, а содержание целиком про консоль логов сборки. Change переименован в `build-log-console`, требования перенесены под capability `repository-build-tasks`, префикс идентификаторов — `RBT`, номера выданы платформой.

# What changes

- Консоль логов сборки как отдельное раскрываемое представление на странице задачи сборки: записи, а не одна строка.
- Разбор лога на записи с уровнем и подсветкой: ошибка — красным, предупреждение — жёлтым, остальное — обычным (message:1).
- Ограничение ответа числом записей и правило отбрасывания с явным полем объёма отброшенного (message:12), вместе со сценарием для лога короче предела (message:19).
- Источник данных с именем маршрута и поля: `GET /repos/{id}/commits/{sha}/check-runs`, поле `details_json`, внутри него `logs` (message:13, message:18).

# Impact

Затронутые capability: `repository-build-tasks` (новая дельта; существующие REQ-RBT-001…006 не меняются). Код: серверная выдача логов поверх существующего маршрута `GET /repos/{id}/commits/{sha}/check-runs` (`apps/server/src/check_runs.rs`, `CheckRunResponse::details_json`) и страница задачи сборки во фронтенде. Документы: этот change. Зависимости от других change'ов: нет; опирается на уже принятую capability `repository-build-tasks` и на уже существующий check-run API (`crates/metadata/src/check_run.rs`, `P2-8`).

Развилки по имени маршрута и поля больше нет: они прочитаны в коде и названы выше, поэтому задача 1.1 опирается на реальный контракт, а REQ-RBT-010 проверяем по этим именам (message:18).