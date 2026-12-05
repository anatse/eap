# EAP — Performance & Resource Efficiency Audit

## Why

Предварительный идентификатор OpenSpec change: `performance-resource-efficiency-audit`.
Owner Decision (исходный): GO на P0.1 — Measurement Readiness.
Owner Review (P0.1R): Measurement Readiness Gate НЕ пройден; P0.1 принят частично
(в части выполненного архитектурного аудита). P0.2, P0.3, P0.4 остаются HOLD.
P0.1R — Readiness Completion — выполняется в рамках этого change'а (без нового
параллельного change'а). Ограничение P0.1R: один исследовательский сеанс,
не более четырёх инженерных часов, без платных benchmark-серий, без изменения
production runtime, схемы БД, lifecycle contracts и System Development Context.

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

## Решение Owner Review (P0.1R)

Зафиксировано в `design.md`, разделы «Идентичность репозитория»,
«REQ-MAE-002 и REQ-MAE-009», «Доступность измерений», «Инструментационные gaps»,
«Фикстуры», «Sampling Plan», «Бюджет P0.2–P0.3», «Решения владельца»,
«P0.1 Exit Checklist». Итоговая рекомендация и статус Gate — в design.md §P0.1R.9.

## Идентичность репозитория (fact, не изменять зеркалирование)

- Канонический репозиторий разработки: локальный/unclaimed mirror
  `ssh://git@127.0.0.1:2233/unclaimed/enterprise-git-platform.git` (origin).
- Актуальная основная ветка локального dev-репозитория: `master`
  (`origin/HEAD -> origin/master`).
- Исходный commit аудита (base): `7610c7238` (master).
- Head commit change'а: `d6752f11e` (ветка `p0-1-measurement-readiness`).
- Публичный GitHub `anatse/eap`: ветка по умолчанию `main`; указанные коммиты и
  ветка `p0-1-measurement-readiness` в публичном репозитории отсутствуют.
- Направление зеркалирования: не изменяется; репозитории не синхронизируются
  в рамках этого задания. Расхождение между локальным dev-репозиторием и
  публичным GitHub зафиксировано как факт.
- Чужая работа `feature/repository-mirrors` не затрагивается.
