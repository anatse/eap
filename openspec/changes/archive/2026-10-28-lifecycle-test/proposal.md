# Тестируемость определений процесса: `xtask lifecycle-test` (Ф2 архитектуры v2, четвёртый срез)

## Why

Три среза Ф2 (`evidence-graph`, `evidence-gated-transitions`, `evidence-producers`, все в архиве) сделали так, что переход процесса может требовать Evidence (`requires`), а чистая функция `evaluate_requirements` (`crates/spec/src/evidence_gate.rs`) говорит, какие требования закрыты. Определение процесса при этом проверить заранее нельзя: ошибка в `requires` (не тот контекст проверки, лишнее или забытое требование) видна только на живом change.

- `architecture-v2/design.md` §14.2 обещает `xtask lifecycle-test <definition> <scenario>`: прогон определения на сценарии из фактов (Evidence) без исполнения; сценарии лежат рядом с определением в Git. Команды нет: `apps/xtask/src/main.rs` не знает `lifecycle-test`.
- Единственное определение в репозитории, `openspec/processes/ai-product-lifecycle.yaml`, не содержит ни одного `requires` (проверено `grep -c requires`: 0). Все его переходы идут по метке `condition` (`always` ×4, `checks_passed`, `dev_verified`, `review_resolved`, `rework_requested`, `specification_approved`). Тесты `requires` живут в `apps/server/src/tests/product_process_requires_tests.rs` на определениях, склеенных строками в коде, а не на файле из Git.
- Значит, прогонять `lifecycle-test` на реальном определении пока нечего: что именно он проверяет, — развилка LCT-D1 в `design.md`.

## What changes

- Capability `lifecycle-test` (REQ-LCT-001…003): сценарий из фактов лежит рядом с определением; `xtask lifecycle-test` разбирает определение и сценарий тем же кодом, что платформа, и сообщает, какие переходы разрешены и какие требования открыты; расхождение с ожиданием сценария даёт ненулевой код возврата; команда подключена к `make lint` и CI.
- Решения LCT-D1…LCT-D5 вынесены пользователю (`design.md`), ни одно не принято.
- Не входит: рекурсивный обход графа от `Released`, замена `condition` на `requires`, снятие D3, исполнение процесса, живой стенд.
- Код не входит в этот документальный change.

## Impact

- Capability: новая `lifecycle-test`. Capability `evidence-gated-transitions` не меняется: правило остаётся в `evaluate_requirements`, команда его не копирует (REQ-AWA, «тест исполняет артефакт, а не его копию»).
- Код последующей реализации: `apps/xtask` (команда, зависимость от `spec` и `metadata`), сценарии рядом с определением в `openspec/processes/`, `Makefile` и `.github/workflows/ci.yml`.
- Зависимости от других change'ов нет: `evidence-gated-transitions` и `evidence-producers` в архиве.
