# Исполняемая приёмка по сценариям OpenSpec

## Why

Upstream OpenSpec описывает `#### Scenario:` как конкретный пример поведения,
который может стать автоматическим тестом ([Writing Good Specs](https://github.com/Fission-AI/OpenSpec/blob/main/docs/writing-specs.md)).
Наш парсер уже извлекает `<!-- verify: context=...; command=... -->`
(`crates/spec/src/parser.rs:160`), а `spec/traceability` сопоставляет объявленный
context с опубликованным Check Run (`apps/server/src/spec_traceability.rs:241`).
Этот механизм читает результат проверки, но не запускает сценарий; без объявления
verify сценарий остаётся только текстом. `REQ-AGENT-SDD-015` ограничивает связь
пилотными сценариями, а `REQ-AIP-009` требует живого прогона MVP. Для будущих
change пока нет общего правила, по которому реализацию принимают по всем
обязательным сценариям её спецификации.

## What changes

Новая capability `acceptance-scenario-execution` задаёт версионируемую связь
сценария OpenSpec с исполняемой проверкой, безопасный запуск проверки по точному
SHA и приёмочный gate, использующий фактические результаты каждого обязательного
сценария. Текст сценария остаётся источником ожидаемого поведения; check и
evidence доказывают его для конкретной реализации.

Это следующий этап **после MVP**. Текущие AAP 5.1 и MVP 7.1–7.3 проходят по
сценариям в своих spec-дельтах вручную с сохранённым evidence; новый runner не
является их зависимостью и не меняет приёмку задним числом.

## Impact

- Capability: новая `acceptance-scenario-execution`, расширяющая
  `REQ-AGENT-SDD-015` без правки его контракта; использует `REQ-AIP-009` и
  repository-native checks.
- Код будущего среза: `crates/spec`, проекция OpenSpec, запуск репозиторных
  проверок, `spec/traceability`, Merge Gate и витрина change.
- Документы: сценарии остаются в `spec.md` change и после archive в основной
  capability; результаты привязываются к требованию, сценарию и SHA.
