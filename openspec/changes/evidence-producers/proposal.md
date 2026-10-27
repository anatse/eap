# Производители Evidence для Dev-проверки и ревью (фаза Ф2 архитектуры v2, третий срез)

## Why

Два первых среза Ф2 (`evidence-graph` и `evidence-gated-transitions`, оба в архиве) дали таблицу `evidence`, правило `satisfies` и поле `requires` у перехода. Но `requires` умеет два вида требований, и оба питаются проверками коммита и validation-исполнением. Решение EGT-D3 прямо оставило за бортом Dev-проверку и ревью: «для них нет производителей Evidence».

- Производителей три: `crates/metadata/src/check_run.rs:237`, `crates/metadata/src/validation_execution.rs:403` и итог run'а (`agent.reported`). `crates/metadata/src/evidence.rs:307` (`satisfies`) закрывает только `check.completed` и `validation.completed`. Dev-сессия и ревью в Evidence не пишутся.
- Dev-проверка живёт в `dev_verification_session` (`db/changelogs/0131-dev-verification-session.sql`). Строка привязана к `spec_execution_plan`, а не к коммиту, и обновляется на месте (`apps/server/src/dev_verification.rs:236`). Её итог читает только SQL-функция вывода стадии (`db/changelogs/0179-product-process-delivery-visits.sql:168`).
- Ревью живёт в `mr_review`, строка перезаписывается на `(mr_id, reviewer_subject)` (`crates/metadata/src/mr_review.rs:157`); SHA в строке нет.
- Единственное место, где код сам продвигает стадию за Dev-проверкой, это человеческое ревью: `crates/spec/src/store.rs` около 2150 (`review_resolved`). Переход `review_to_acceptance` можно сделать зависимым от Dev-проверки только если у неё есть Evidence. Сегодня зависимость выражает только метка `condition`, а метка не проверка (`evidence-gated-transitions`, раздел Why).
- Критерий выхода Ф2 в `architecture-v2` (`design.md`, раздел 24) — «переходы только по доказательствам». Для перехода после ревью он без этого среза не выполнен.

## What changes

- Capability `evidence-producers` (REQ-EVP-001…004): Dev-проверка и ревью пишут Evidence; `requires` понимает требования `dev_verified` и `review_approved`; старые определения и старые сессии работают как прежде.
- Dev-проверка: запрос запуска может назвать `implementation_sha`; терминальный итог сессии пишет утверждение `dev_verification.completed` на этот коммит. Решение EVP-D1 принято пользователем 2026-10-27: субъект — коммит.
- Ревью: каждое решение ревьюера добавляет утверждение `review.submitted` на коммит, который был головой MR в момент решения. Решение EVP-D2 принято пользователем 2026-10-27.
- Решения EVP-D3…EVP-D5 приняты пользователем 2026-10-27 по рекомендациям (вариант A): `dev_verified` закрыто при `succeeded` и совпадении версий; `review_approved` закрыто при одобрении человека без действующего запроса изменений; `implementation_sha` — необязательное поле запроса, без угадывания.
- Не входит: замена `condition` на `requires`, снятие наблюдаемости со стадии `dev_verification`, `xtask lifecycle-test`, рекурсивный обход графа от `Released`, MCP-инструмент чтения Evidence, решение по `ObservabilityAdapter`, смена опубликованного `ai-product-lifecycle.yaml`.
- Код не входит в этот документальный change.

## Impact

- Capability: новая `evidence-producers` (REQ-EVP-001…004). `evidence-graph` и `evidence-gated-transitions` не меняются; перечень видов требований из REQ-EGT-001 расширяется REQ-EVP-003.
- Код последующей реализации: миграция `db/changelogs` (nullable `dev_verification_session.implementation_sha`), `apps/server/src/dev_verification.rs`, `apps/server/src/merge_requests.rs` (`submit_review`), `crates/metadata/src/evidence.rs` (`satisfies`), `crates/spec/src/product_process.rs` и `crates/spec/src/evidence_gate.rs` (новые виды), тесты `apps/server/src/tests`.
- Зависимости от других change'ов нет: оба предыдущих среза Ф2 в архиве.
