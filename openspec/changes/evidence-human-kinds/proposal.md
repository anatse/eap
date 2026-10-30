# Виды Evidence для человеческих переходов (фаза Ф2 архитектуры v2, пятый срез)

## Why

Ф2 в `architecture-v2` требует «переходы только по доказательствам». Срезы `evidence-graph`, `evidence-gated-transitions`, `evidence-producers`, `condition-to-requires` и `checks-by-check-runs` закрыли проверки коммита, Dev-проверку и ревью. Два человеческих перехода остались без вида Evidence:

- `specification_approved` — метка перехода в `ai-product-lifecycle` (`crates/spec/src/product_process.rs:673`). Вида Evidence нет, поэтому метка не проверяется кодом. По комментарию у `product_process.rs:732` такая метка проходит без `requires`.
- `human_acceptance` — приёмка человеком на голову change'а. Вида Evidence нет; решение о приёмке живёт вне Evidence.

Решение пользователя 2026-10-30 (принята рекомендация): у обоих переходов появляются виды Evidence, на которые `requires` может ссылаться. Вид `archived` не заводится: это конечное состояние, гейтить нечего.

## What changes

- Capability `evidence-human-kinds` (REQ-EVK-001…003): два новых вида требований `spec_approved` и `human_accepted`; правило закрытия — только по решению человека; применение на переходах.
- Производители: одобрение спецификации и приёмка человеком пишут утверждения в Evidence на коммит, в той же транзакции, что и решение.
- Метки `specification_approved` и `human_acceptance` в определении процесса получают парные `requires` (правило CTR-D1 из `condition-to-requires`: метка, которая называет ожидаемый факт, объявляет его `requires`).
- Решения, принятые этим change'ем по умолчанию (записаны в `design.md`): субъект утверждения — коммит; одобрение агента не закрывает ни один из двух видов.
- Не входит: `archived`, живой прогон схемы 2 через три перехода (нужен стенд и Explore, решение пользователя отдельно), код. Этот MR документальный; код — отдельный MR после приёмки спеки.

## Impact

- Capability: новая `evidence-human-kinds` (REQ-EVK-001…003). `evidence-gated-transitions` (REQ-EGT-001) и `evidence-producers` (REQ-EVP-003) не меняются по тексту, но их перечень видов расширяется.
- Код последующей реализации: `crates/spec/src/product_process.rs`, `crates/spec/src/evidence_gate.rs`, `crates/metadata/src/evidence.rs` (`satisfies`), точки одобрения спецификации и приёмки в `apps/server` и `crates/spec/src/store.rs`, тесты `apps/server/src/tests/product_process_requires_tests.rs`.
- Определение `ai-product-lifecycle` меняется в реализации, не в этом MR.
- Зависимости от других change'ов: в архиве `evidence-producers` и `condition-to-requires`; других ожиданий нет.
