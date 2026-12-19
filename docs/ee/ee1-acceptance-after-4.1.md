# EE-1 slice e: измеренный after-кейс acceptance (task 4.1)

Кандидат: SHA `99510421d1fcc756eff91aa3d17b387655deea2d` (master, 2026-12-19).
Кейс эквивалентен baseline-матрице MR 02f263d1 (candidate 7aaa683a): тот же набор
12 обязательных SDEL-сценариев, та же процедура (общий suite → 12 последовательных
`run_required_acceptance` на том же exact SHA). Scenario keys вычислены платформенным
алгоритмом (`spec::task_graph::bind_scenario_tasks` / `scenario_key`) на дереве
кандидата; множество совпадает с baseline-матрицей. Никаких synthetic evidence:
все цифры — из stored validation execution records и логов.

## Прогон

- Общий suite: execution `f479359d`, 13:22:00.4–14:02:06.5 UTC (**40m06s**), 55 задач,
  все success — включая все 12 sdel-* задач и оба ранее флейкащих теста
  (reviewer-e2e, web-product-process-phase-result).
- Acceptance: 12 executions 14:07:40–14:54:50 UTC (**интервал 47m10s**,
  сумма длительностей **46m33s**), строго последовательные, все succeeded.

## Физические факты (after)

- **13 физических executions** на SHA: 1 suite + **12 acceptance pods**.
  Каждый `run_required_acceptance` создал собственный pod, свежий checkout.
- **12 отдельных компиляционных контекстов**: spec-package задачи исполняют тесты
  внутри pod'а за ~8s (контейнер 14:07:40→14:07:48 и аналогично) — холодной компиляции
  spec/metadata-задач нет (тёплый build cache); server-package задачи — ~7 мин на pod,
  как в baseline.
- **15 individual test executions** (2+1+1+2+2+1+1+1+1+1+1+1), **11 distinct identities** —
  идентично baseline.
- **4 повторных исполнения по identity** — та же структура, что в baseline:
  change-class A/B — 2 pod'а одной задачи; adoption-held-change / task-hold-survives-release
  — один тест в двух pod'ах; held-task-no-run / old-controller-hold — один тест в двух pod'ах.
- Trusted verification manifest в хранимых логах acceptance-pod'ов не наблюдается
  (лог усечён на 64 КБ — известный дефект f0f30e39); по логам suite (тот же лимит)
  сбор манифеста также не виден. Факт ингеста trusted results остаётся непроверенным
  из stored records этого прогона.

## Before/after (сопоставимые метрики)

| Показатель | Baseline (MR 02f263d1) | After (99510421d) |
|---|---|---|
| Дополнительные acceptance Jobs | 12 | **12** — без изменений |
| Дополнительные холодные сборки | 12 (сумма 42m01s) | 12 pods; компиляция spec-задач ~8s внутри pod'а, server-задач ~7 мин |
| Сумма длительностей acceptance | 45m54s | 46m33s |
| Интервал acceptance (первый старт → последний финиш) | 46m11s | 47m10s |
| Повторные исполнения тестов | 4 | **4** — без изменений |
| Покрытие обязательных сценариев | 12/12 | 12/12 succeeded |
| Общий suite | 23m34s (меньший состав задач) | 40m06s (55 задач; состав вырос, напрямую не сопоставим) |

## Вывод (честный, без объявления экономии гарантированным эффектом)

1. **Критерий «0 дополнительных acceptance Jobs при полном покрытии suite» на пути
   acceptance-запроса не достигнут**: `run_required_acceptance` безусловно резервирует
   физическое исполнение; unified verification planner (2.2) в этом пути не
   консультируется; дедупликации одинаковых задач между разными сценариями нет
   (идемпотентность 2.3 — по scope+check_context+SHA, а контексты у сценариев разные).
2. Реализованный и проверенный объём EE-1 — фундамент, а не сквозной эффект:
   trusted ingestion (1.x), identity (2.1), planner как библиотека (2.2),
   scheduler reconciliation (2.3), deterministic acceptance projection (3.1),
   единый gate explanation (3.2), MR UI (3.3). Их потребительские эффекты покрыты
   тестами слайсов; физический сквозной эффект переиспользования в прод-пути
   acceptance ещё не подключён.
3. Gate-level reuse (satisfied obligations из trusted results suite) в этом кейсе
   не упражнялся: ни один MR с SDEL-обязательствами в прогоне не участвовал,
   поэтому его вклад в «0 jobs» из этого замера не следует.
4. Единственный измеренный физический выигрыш — устранение холодной компиляции
   spec/metadata-задач (~1m10s → ~8s на pod, побочный эффект build cache, не EE-1).
5. Фактический суммарный календарный интервал (suite + acceptance): 87m16s
   против 72m14s в baseline — suite вырос по составу; сопоставление «экономии»
   по этой метрике некорректно и не заявляется.

## Uncertainty

- Собственно reuse-suite-результатов (REQ-UVE-006) в acceptance-запросе не
  проверен физически: для его проявления нужен MR, несущий обязательства, —
  отдельный кейс.
- CPU-seconds/memory-time недоступны (телеметрия через MCP отсутствует —
  measurement gap, как и в baseline).
- Полнота trusted-манифестов этого прогона из stored records не подтверждается
  (усечение логов, f0f30e39).

## Источники

- Baseline: `docs/ee/ee0-baseline-sdel-2.2.md` (исправленная редакция).
- Прогон: execution records `f479359d` и 12 acceptance executions на
  SHA `99510421d` (list/get_validation_execution, 2026-12-19).
- Scenario keys: `spec::task_graph::bind_scenario_tasks` на дереве кандидата.
