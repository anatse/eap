# Переходы по доказательствам: `requires` у перехода процесса (фаза Ф2 архитектуры v2, второй срез)

## Why

Первый срез Ф2 (`evidence-graph`, в архиве) создал таблицу `evidence`, подключил к ней проверки коммита, validation-исполнения и итог run'а и дал читать это через `GET /repos/{id}/evidence`. Критерий выхода Ф2 в `architecture-v2` (`design.md`, раздел 24) этим не закрыт: «вопрос "почему разрешено" отвечает API-запросом на реальном change; `agent.reported` не продвигает стадию (red-тест)». Переход процесса по-прежнему ничего не требует от Evidence.

- Переход (`ProductProcessTransition`, `crates/spec/src/product_process.rs`) имеет поле `condition`, закрытый перечень меток (`always`, `checks_passed`, `review_resolved` и другие). Метка служит ключом поиска перехода, а не проверкой: `crates/spec/src/store.rs` в трёх местах (около строк 1754, 2020, 2055) ищет переход с нужной меткой и сразу продвигает стадию. Доказательство проверяется отдельно, вручную для каждой стадии (например, `mr_review` с `author_kind = 'human'` около строки 2012).
- Состояние стадий `checks` и `dev_verification` не продвигается кодом, а выводится: SQL-функция `product_process_delivery_observation` (`db/changelogs/0179-product-process-delivery-visits.sql`) читает `mr_status_check` и `dev_verification_session` и пишет посещение стадии. Она не читает `evidence`.
- Значит, перехода, который можно было бы подчинить Evidence на стадии проверок, в коде сегодня нет. Это развилка EGT-D5 (`design.md`), и она остаётся открытой.

## What changes

- Capability `evidence-gated-transitions` (REQ-EGT-001…003): переход может объявить `requires`, список требований к Evidence; определение с неизвестным требованием отвергается при публикации; переход с `requires` не выполняется, пока Evidence не закрывает каждое требование, а решает только `satisfies`, так что `agent.reported` не закрывает ни одного; платформа по запросу отвечает, почему переход разрешён или не разрешён.
- Решения EGT-D1…EGT-D4 приняты пользователем 2026-10-27 по рекомендациям (`design.md`): объём среза, `requires` рядом с `condition`, только требование `checks_passed` в этом срезе, проверка только по `satisfies`.
- Решения EGT-D5 и EGT-D6 приняты пользователем 2026-10-27 по рекомендациям (вариант A в обоих): EGT-D5, где `requires` проверяется (чистая функция и три существующих места продвижения или вывод состояния в SQL), и EGT-D6, какие коммиты change'а читает требование.
- Не входит: снятие D3 у `product_process`, `xtask lifecycle-test`, рекурсивный обход графа от `Released`, инструмент MCP для чтения Evidence, производители Evidence для `dev_verification_session`, `agent_provenance` и ревью, замена `condition` на `requires`.
- Код не входит в этот документальный change.

## Impact

- Capability: новая `evidence-gated-transitions` (REQ-EGT-001…003). Capability `evidence-graph` не меняется: правило `satisfies` остаётся единственным местом, где сказано, что доказывает строка.
- Код последующей реализации: `crates/spec/src/product_process.rs` (поле `requires`, валидация), функция проверки в `crates/spec` рядом с `crates/metadata/src/evidence.rs`, места продвижения стадий в `crates/spec/src/store.rs`, REST в `apps/server`. Миграция схемы в этом срезе не нужна, если EGT-D5 решён вариантом A.
- Зависимости от других change'ов нет: `evidence-graph` в архиве.
