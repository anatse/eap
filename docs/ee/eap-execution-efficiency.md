# EAP Execution Efficiency (EE) — программный пакет

Статус: proposal/design на Owner Design Acceptance. Production implementation — HOLD.

## 1. Проблема

Главная единица эффективности — успешно принятое инженерное изменение. Замер на реальном кейсе
(MR SDEL 2.2, candidate 7aaa683a) показал: количество acceptance scenarios определяет количество
физических Jobs; каждая проверка получает отдельный pod с холодной компиляцией и повторной
подготовкой окружения, хотя идентичные тесты уже исполнены общим suite на том же exact SHA.
Детали и цифры — ee0-baseline-sdel-2.2.md.

## 2. Измеренный baseline (закрыт)

- 12 acceptance executions, 12 cold compilations, 12 pods, 18 individual test runs, 9 distinct test identities;
- ~23.5 мин общий suite + ~42 мин acceptance, строго последовательно (wall-clock ~72 мин);
- 3 executions полностью дублируют другие по test identity;
- экономия до ~54% суммарной длительности — верхняя оценка (uncertainty: suite individual results,
  feature compatibility, фактическое потребление CPU/memory — unknown).

## 3. Архитектурный принцип

Модель выполняет интеллектуальную работу; платформа — детерминированную. Планирование исполнений,
deduplication, сопоставление результатов с obligations и projection evidence — платформенный
execution layer, не model turn.

## 4. Направления

- EE-1 Unified Validation and Acceptance Evidence — ee1-design.md (detailed).
- EE-2 Context Efficiency and Async Execution — ee2-ee4-preliminary.md.
- EE-3 Progressive MCP / Skills / Code Mode — там же.
- EE-4 Hybrid Local/Cloud Model Routing — там же.

## 5. Инварианты (сохраняются целиком)

OpenSpec source of truth, stable requirement identity, candidate-aware acceptance, exact-SHA
enforcement, trusted evidence, historical provenance, immutable snapshots, authorization, holds,
human-only approvals, budgets, auditability. Запрещено: synthetic evidence, пересборка исторической
evidence, обход Merge Gate/policy, ослабление acceptance requirements.

## 6. Roadmap

1. Owner Design Acceptance EE-1 (этот пакет).
2. EE-1 implementation slices (после GO): (a) trusted result manifest + ingestion; (b) unified
   planner + dedup; (c) acceptance projection + zero-test fix c06907bb; (d) Merge Gate integration
   (дефект 21dcc54c) + UI/API; (e) регрессии + before/after на воспроизводимом MR.
3. EE-2 после измерений context overhead (Context Fabric experiments как база).
4. EE-3 read-only pilot после Design Acceptance; платные эксперименты HOLD.
5. EE-4 на основании Model Gateway/Worker Profiles, без второго router.
6. EE-5 integrated acceptance на воспроизводимом lifecycle.

Owner decisions, требуемые сейчас: только Design Acceptance EE-1. Прочее — инженерные решения внутри design.md.
