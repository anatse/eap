# AgentRuntime SPI и первый платформенный runtime

## Why

Фаза Ф3 архитектуры v2 требует сделать runtime заменяемым, сохранив собственный loop основной реализацией: `openspec/changes/architecture-v2/design.md:689-729`. Решение AV2-D8 оставляет платформенный loop первым, а Rig — кандидатом второй реализацией после spike 2.5: `openspec/changes/architecture-v2/design.md:746-809`.

Сейчас loop и его жизненный цикл находятся в `apps/agent-controller/src/worker.rs:1915-2010`; controller запускает его из `apps/agent-controller/src/lib.rs:2895`. Roadmap Ф3 требует обернуть loop без изменения поведения и иметь contract-тест для двух реализаций: `openspec/changes/architecture-v2/design.md:1621-1649`.

Spike 2.5 показал, что Rig можно проверять как вторую реализацию, но оставил ограничения: агрегированный usage может занижаться, checkpoint не должен сохранять сериализованный `AgentRun` Rig, а остановка Rig приходит как `Cancelled` и требует различать pause/cancel по платформенному сигналу.

## What changes

- Вводится capability `agent-runtime` с контрактом, достаточным для заменяемого runtime и общих contract-тестов.
- `PlatformLoopRuntime` оборачивает существующий loop без изменения поведения.
- Rig описывается как кандидат второй реализации `AgentRuntime`; тестовый контракт запускается против обеих реализаций.
- Граница SPI, хранение истории и семантика pause/cancel остаются открытыми решениями с вариантами, ценой и рекомендацией в `design.md`.
- Код не входит в этот документальный change.

## Impact

- Capability: новая `agent-runtime`.
- Код последующей реализации: `apps/agent-controller/src/worker.rs`, `apps/agent-controller/src/lib.rs` и новый crate SPI/runtime; первые два файла — горячая зона и требуют предварительного согласования пользователя перед задачей, которая их меняет.
- Документы: новая спецификация и change Ф3.
- Основание: принятые AV2-D8 и результаты spike 2.5; change не меняет решение о первичности платформенного loop и не переводит production на Rig.
