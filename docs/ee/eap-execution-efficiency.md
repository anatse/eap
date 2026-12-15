# EAP Execution Efficiency (EE) — программный пакет

Статус: архитектура принята (Owner Design Acceptance PASS). Production implementation — HOLD до
принятия нормативного OpenSpec change ee1-unified-verification-evidence (MR 9e02ce81).

## 1. Проблема

Главная единица эффективности — успешно принятое инженерное изменение. Замер на реальном кейсе
(MR SDEL 2.2, candidate 7aaa683a) показал: количество acceptance scenarios определяет количество
физических Jobs; каждая проверка получает отдельный pod с холодной компиляцией и повторной
подготовкой окружения, хотя идентичные тесты уже исполнены общим suite на том же exact SHA.
Детали и цифры — ee0-baseline-sdel-2.2.md.

## 2. Измеренный baseline (закрыт; исправленные итоги по логам)

- 12 acceptance executions, 12 cold compilations, 12 pods;
- 15 individual test executions, 11 distinct test identities, 4 повторных исполнения по identity;
- метрики времени: общий suite 23m34s; интервал acceptance executions 46m11s; сумма длительностей
  холодных компиляций 42m01s; общий календарный интервал 72m14s; заявленные ранее «около 36 минут»
  full agent/validate из stored records этого кандидата не воспроизводятся (см. baseline);
- сопоставимая верхняя оценка устраняемого объёма: до 45m54s из суммы длительностей исполнений
  (suite 23m34s + acceptance 45m54s), т.е. ~66% суммы длительностей или ~64% календарного интервала —
  верхняя граница до завершения compatibility analysis; 54% ранее сообщённая цифра не является
  доказанным эффектом;
- uncertainty: suite individual results, feature compatibility, фактическое потребление CPU/memory — unknown.

## 3. Архитектурный принцип

Модель выполняет интеллектуальную работу; платформа — детерминированную. Планирование исполнений,
deduplication, сопоставление результатов с obligations и projection evidence — платформенный
execution layer, не model turn.

## 4. Направления

- EE-1 Unified Validation and Acceptance Evidence — ee1-design.md (detailed, принят);
  нормативный контракт — openspec/changes/ee1-unified-verification-evidence.
- EE-2 Context Efficiency and Async Execution — ee2-ee4-preliminary.md (направление, не авторизация реализации).
- EE-3 Progressive MCP / Skills / Code Mode — там же.
- EE-4 Hybrid Local/Cloud Model Routing — там же.

## 5. Инварианты (сохраняются целиком)

OpenSpec source of truth, stable requirement identity, candidate-aware acceptance, exact-SHA
enforcement, trusted evidence, historical provenance, immutable snapshots, authorization, holds,
human-only approvals, budgets, auditability. Запрещено: synthetic evidence, пересборка исторической
evidence, обход Merge Gate/policy, ослабление acceptance requirements.

## 6. Roadmap

1. Принятие нормативного OpenSpec change EE-1 (proposal lifecycle, adoption, execution release).
2. EE-1 implementation slices: (a) trusted result manifest + ingestion; (b) build/workload identities,
   unified planner + dedup; (c) acceptance projection; (d) Merge Gate integration (дефект 21dcc54c) +
   UI/API; (e) before/after на воспроизводимом MR.
3. SDEL L3 (Typed Execution Configuration) после EE-1.
4. EE-2 detailed design после измерений context overhead; EE-3 read-only pilot после отдельного
   Design Acceptance; платные эксперименты HOLD.
5. EE-4 после measurement/model effectiveness evidence; без второго router.
6. EE-5 integrated acceptance на воспроизводимом lifecycle.
