# EAP — Performance & Resource Efficiency Audit

## Why

Предварительный идентификатор OpenSpec change: `performance-resource-efficiency-audit`.
Owner Decision: GO на P0.1 — Measurement Readiness. Остальные этапы (P0.2, P0.3, P0.4)
в HOLD до утверждения программы измерений, бюджета и необходимых разрешений.

Главная цель — получить доказательный, экономически обоснованный план повышения
эффективности EAP без нарушения существующих архитектурных и инженерных контрактов.
Главной единицей эффективности считать успешно завершённое и независимо принятое
инженерное изменение (включая все задачи, стадии, Agent Runs и attempts, вызовы
модели и инструментов, компиляцию и тестирование, checkpoint и recovery, retries,
неудачные попытки, обязательные проверки и evidence, достижение acceptance criteria).

Не оптимизировать скорость отдельного компонента в ущерб эффективности полного
процесса. Не вводить новые подсистемы, если существующие механизмы EAP позволяют
решить задачу.

Предварительные направления (гипотезы, не заранее обоснованные): прогрев
исполнительных окружений, сокращение cold start, оптимизация Git checkout,
кэширование зависимостей и сборок, оптимизация вызовов MCP, параллельное
выполнение независимых инструментов, уменьшение сохраняемого/восстанавливаемого
состояния, эффективность Context Fabric и Harness Token Economy, оптимизация
lifecycle исполнительной среды, наблюдаемость полного процесса исполнения.

## What changes

Новый OpenSpec change `performance-resource-efficiency-audit` — фаза P0.1
Measurement Readiness (только подготовка программы измерений, без реализации
оптимизаций O1–O7 и без изменения production runtime):

- `proposal.md` — этот файл.
- `design.md` — архитектурная карта исполнения, инвентаризация существующих
  оптимизаций, проверка REQ-MAE-002/REQ-MAE-009, Measurement Inventory,
  Instrumentation Gap Register (FIX / ACCEPT / DROP SCENARIO),
  pre-registered benchmark protocol, benchmark fixtures (классы D1–D3),
  первичные и диагностические метрики, правила статистического анализа,
  политика недетерминизма модели, Quality Regression Guard, cache state matrix,
  процедура проверки instrumentation overhead, бюджет с жёсткими потолками,
  stop-loss и правила остановки, карта конфликтов с System Development Context,
  предварительный исследовательский протокол.
- `tasks.md` — задачи P0.1 (шаги 1–10 раздела 22 задания) со статусами и
  контрольными точками.
- `scope.yaml` — область репозитория платформы.
- `specs/` — намеренно пусто: P0.1 не вводит новых требований capability и не
  меняет действующие контракты; spec deltas не создаются до обоснования
  нормативных изменений (раздел 20 задания).
- `evidence/` — ссылки на проверенные факты кода (файл:строка), а не полные
  транскрипты.

## Impact

- Capability: ни новая, не изменяемая. Change подготавливает программу
  измерений для будущих optimization change'ов O1–O7 (раздел 15 задания).
- Код: production runtime не меняется. Инструментальные изменения (P0.2) не
  реализуются на этом этапе — только определяются (шаг 7).
- Зависимости: опирается на принятые capability `agent-working-agreement`,
  `agent-observability`, `operational-resource-efficiency`, `agent-run-journal`,
  `agent-runtime-images`, `managed-agent-execution`, `harness-token-economy`,
  `agent-work-continuity`, `architecture-v2`, `model-gateway`.
- Координация: параллельно выполняется change System Development Context;
  при конфликте изменений приоритет у System Development Context (раздел 19
  задания). Карта пересечений в design.md, раздел «Интеграция».
- Статус: **предложение на рассмотрение**. P0.1 завершается Owner
  Measurement Readiness Review. Переход к P0.2 без разрешения владельца
  запрещён.
