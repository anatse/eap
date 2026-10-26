# Evidence Graph: доказательства становятся фактами, а не состоянием таблиц (фаза Ф2 архитектуры v2, первый срез)

## Why

Цель Ф2 в `architecture-v2` (`design.md`, разделы 14, 15 и 24) — «переходы только по доказательствам». Приёмка workbench 5.1 принята пользователем 2026-10-26, поэтому Ф2 может начинаться. Проверка кода `master` `01df7f70e` показала, что единого места для доказательств нет, а строка плана про Ф2 содержит больше, чем нужно для первого шага.

- Доказательства лежат в разрозненных таблицах. Проверка коммита — `mr_status_check` (`db/changelogs/0018-check-run.sql`), одна строка на тройку `(repo_id, sha, context)`, которая меняется на месте: `queued` → `in_progress` → `completed`, повтор проверки перезаписывает вердикт. Прогон тестов на точном SHA — `validation_execution` (`db/changelogs/0200-validation-execution.sql`), его терминальное состояние пишет `UPDATE` в `crates/metadata/src/validation_execution.rs:384`. Ответ «какие проверки были у этого коммита в момент решения» таблица `mr_status_check` дать не может: прежний вердикт затёрт.
- У проверки коммита два писателя, а не один: `crates/metadata/src/check_run.rs:196` (путь `post_check_run` и REST) и `crates/spec/src/store.rs:3909` (вставка завершённой проверки из кода спецификаций). Всё, что подключается к «одному месту записи проверки», пропустит второго.
- Продвижение стадии сегодня опирается на отдельные проверки в коде, а не на общий предикат: стадия Discovery идёт вперёд по «verified Explore Run result» (`crates/spec/src/store.rs`, около строки 1780), стадия review — по `mr_review` с `author_kind = 'human'` и `state = 'approved'` (около строки 2010), статус `repository_change` — по `can_advance_to` (`advance_repository_change`, около строки 2964). Общего вопроса «чем подтверждён этот переход» нет.
- Сообщение агента отличается от доказательства только соглашением. Правило «terminal run без evidence не зелёный» записано в workbench 2.3, но места, где различие хранится как факт, нет, поэтому красного теста на «сообщение агента не продвигает стадию» написать не на чем.
- Трейт `ObservabilityAdapter` (`crates/adapter-contracts/src/observability.rs`) не имеет production-реализации, только тестовый double. Исключение для него в `apps/xtask/spi-contracts.yaml` отдаёт решение «реализовать или удалить» в Ф2 (ADR-V2-004). Потребителя, названного Evidence `runtime.verified`, нет.

## What changes

- Capability `evidence-graph` (REQ-EVG-001…005): неизменяемое Evidence с субъектом, типом утверждения, телом, digest и происхождением; существующие источники — проверки коммита и validation-исполнения — пишут Evidence при терминальном состоянии и не теряют своих таблиц; терминальный run пишет `agent.reported`, и оно не удовлетворяет ни одному утверждению; REST отвечает, какие доказательства есть у коммита или change'а и что каждое из них может подтвердить; `ObservabilityAdapter` удалён вместе с исключением в `lint-spi`.
- Решения EVG-D1…EVG-D6 приняты пользователем 2026-10-26 по рекомендациям (`design.md`): объём первого среза, тело в Postgres, без backfill, удаление `ObservabilityAdapter`, поле подписи без реализации, совместимость с in-toto только по форме. EVG-D7…EVG-D10 приняты им же 2026-10-26 по рекомендациям: имена утверждений, субъект и привязка к change'у, канонический digest, только REST.
- Не входит: `TransitionRule.requires` и снятие D3 у `product_process`, `xtask lifecycle-test`, рекурсивный обход графа от `Released`, инструмент MCP для чтения Evidence, подпись Evidence, backfill исторических данных, производители для `dev_verification_session`, `agent_provenance` и ревью, перенос тел в object storage.
- Код не входит в этот документальный change.

## Impact

- Capability: новая `evidence-graph` (REQ-EVG-001…005). `workbench`-capability не меняются: правило workbench 2.3 остаётся и получает опору в данных.
- Код последующей реализации: миграция (таблица `evidence`), модуль записи и чтения рядом с `crates/metadata/src/check_run.rs`, вызовы производителей в `crates/metadata/src/check_run.rs`, `crates/spec/src/store.rs` (второй писатель проверок), `crates/metadata/src/validation_execution.rs` и в переходе run'а в терминальное состояние, REST в `apps/server`, удаление `crates/adapter-contracts/src/observability.rs` и строки в `apps/xtask/spi-contracts.yaml` и `apps/xtask/src/lint_spi.rs`. `worker.rs` и `controller/lib.rs` не затрагиваются.
- Зависимости от других change'ов нет: `engineering-change` (Ф1) в архиве, приёмка workbench 5.1 принята.
