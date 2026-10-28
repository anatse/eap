# Замена метки `condition` на `requires` в определении процесса (Ф2 архитектуры v2, пятый срез)

## Why

Четыре среза Ф2 (`evidence-graph`, `evidence-gated-transitions`, `evidence-producers`, `lifecycle-test`, все в архиве) дали переходу способ ждать Evidence (`requires`), производителей Evidence и команду проверки определения. Единственное реальное определение, `openspec/processes/ai-product-lifecycle.yaml`, этим не пользуется: у него 0 `requires`, и все пять нетривиальных переходов описаны меткой `condition`.

- `condition` — закрытое перечисление из восьми значений (`crates/spec/src/product_process.rs`). Код читает его в пяти местах (проверка чтением, без запуска): три поиска «следующего прямого перехода» по `condition == always` или `review_resolved` (`crates/spec/src/store.rs`, строки около 1874, 2162, 2207), решение «этот переход исполняет код» (`evidence_gate.rs`, строки около 181–182), проверка допустимости `rework_requested` (`product_process.rs`, около 408 и 435). Ещё метку показывает страница процессов (`web/src/pages/RepoProductProcessesPage.tsx`).
- Метки `specification_approved`, `checks_passed`, `dev_verified` не читает ни одна ветка исполнения: это подпись для человека, которую никто не проверяет. Определение может написать `condition: dev_verified` и при этом ничего не ждать.
- Для трёх из этих меток Evidence уже есть: `dev_verified` (EVP), `review_approved` (EVP, соответствует `review_resolved`) и `validation_passed` (EVG, ближайшее к `checks_passed`). Для `specification_approved`, `human_acceptance`, `archived` вида требования нет.
- Пока `requires` в реальном определении пусто, `xtask lifecycle-test` проверяет только фикстуру (`apps/xtask/fixtures/lifecycle/`), а реальное определение остаётся без сценариев (LCT-D1, вариант C).

## What changes

- Capability `condition-to-requires` (REQ-CTR-007…009): переход с условием `checks_passed`, `dev_verified` или `review_resolved` обязан объявить соответствующее `requires`; реальное определение объявляет их и получает сценарии `lifecycle-test`; применение `requires` на наблюдаемых стадиях не меняется.
- Решения CTR-D1…CTR-D4 вынесены пользователю (`design.md`), ни одно не принято.
- Не входит: удаление поля `condition` из модели (схема 3), новые виды Evidence для `specification_approved`, `human_acceptance`, `archived`, рекурсивный обход от `Released`, живой запуск процесса на стенде.
- Код не входит в этот документальный change.

## Impact

- Capability: новая `condition-to-requires`. Capability `evidence-gated-transitions` не меняется: правило остаётся в `evaluate_requirements`.
- Код последующей реализации: проверка определения (`crates/spec/src/product_process.rs`), определение `openspec/processes/ai-product-lifecycle.yaml` и сценарии `openspec/processes/ai-product-lifecycle.scenarios.yaml`.
- Риск для чужих данных: определения других репозиториев, у которых есть `condition: dev_verified` без `requires`, перестанут проходить импорт (прежняя проекция сохранится). Названо в `design.md`, CTR-D1.
- Зависимостей от других change'ов нет.
