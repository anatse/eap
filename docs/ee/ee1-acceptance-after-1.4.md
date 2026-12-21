# EE-1 после 1.1–1.4: измеренный after-кейс acceptance (task 2.1)

Кандидат: SHA `65b3d71ebe4d47932a07d2b065bf4414a24dcc1b` (master, 2026-12-20, содержит
1.1–1.4 коррекции), развёрнут на стенд до замера. Кейс эквивалентен baseline-матрице
MR 02f263d1 и after-кейсу 4.1 (`docs/ee/ee1-acceptance-after-4.1.md`): тот же набор
12 обязательных SDEL-сценариев, та же процедура (общий suite → 12 последовательных
`run_required_acceptance` на том же exact SHA). Scenario keys — из
`/tmp/opencode/ee141_keys.tsv` (строки с непустым `CTX`); все 12 приняты платформой
без изменений. Все цифры — из stored validation execution records, verification
records и ответов MCP; никакого synthetic evidence.

## Прогон

- Общий suite: execution `9b466b46`, 18:59:03–19:37:42 UTC (**38m42s**), succeeded.
- Acceptance: **9 executions**, 19:44:06–20:22:06 UTC (интервал **38m00s**, сумма
  длительностей **36m54s**), строго последовательные, все succeeded.
- 3 из 12 запросов создали **0 Jobs**: `sdel-classification-bypass` (2 идентичности
  из `ab7a1113`), `sdel-l1-task-hold-survives-release` (1 из `ffe592d4`),
  `sdel-l1-old-controller-hold` (1 из `a9af8ab6`) — переиспользование через durable
  workload identity (tasks 1.2/1.3), их Check Runs цитируют source execution.

## Физические факты (after)

| execution | сценарий (контекст) | собранных тестов | длительность |
|---|---|---|---|
| ab7a1113 | sdel-functional-without-delta | 2 | 1m29s |
| ac6b985f | sdel-correction-without-delta | 2 | 1m28s |
| 4019237f | sdel-fictional-modified-delta | 1 | 1m30s |
| e0907b6e | sdel-correction-trace | 1 | 7m22s |
| ffe592d4 | sdel-l1-adoption-held-change | 1 | 1m42s |
| 4900b861 | sdel-l1-change-hold-blocks-claim | 1 | 1m38s |
| a9af8ab6 | sdel-l1-held-task-no-run | 1 | 7m12s |
| 5a8fb47a | sdel-l1-cancelled-stay-blocked | 1 | 7m09s |
| 5a58e2da | sdel-l1-pending-intent-held | 1 | 7m17s |

- **10 физических executions на SHA**: 1 suite + **9 acceptance** (baseline/after-4.1: 12).
- **11 individual test executions, 11 distinct identities, 0 повторов** —
  повторные исполнения по identity из baseline (4) устранены полностью.
- Компиляции: spec-задачи в pod'ах ~8s (тёплый build cache, как в after-4.1);
  server-задачи ~7 мин на pod — без изменений.
- Trusted manifest suite-исполнения инжектирован (491 collected result), но
  `completeness = false` (см. первопричину ниже) — reuse от suite предикатом
  запрещён; сработала дедупликация между сценариями и reuse от физических
  sibling-исполнений (их собственные манифесты complete по своим наборам).

## Before/after (сопоставимые метрики)

| Показатель | Baseline (MR 02f263d1) | After-4.1 (99510421d) | **After 1.4 (65b3d71e)** |
|---|---|---|---|
| Дополнительные acceptance Jobs | 12 | 12 | **9** (−3) |
| Запросов без Jobs | 0 | 0 | **3** |
| Индивидуальных исполнений тестов | 15 | 15 | **11** |
| Повторных исполнений по identity | 4 | 4 | **0** |
| Сумма длительностей acceptance | 45m54s | 46m33s | **36m54s** |
| Интервал acceptance | 46m11s | 47m10s | **38m00s** |
| Покрытие обязательных сценариев | 12/12 | 12/12 | **12/12 succeeded** |
| Общий suite | 23m34s | 40m06s | 38m42s |

## Первопричина неполного эффекта (из stored records)

Единственный source-level блокер reuse от suite: инжектированный манифест suite
`9b466b46` имеет `completeness = false`. Причины в `manifest.issues`:

- «count mismatch in section N: summary X/0/0 but per-test lines 0/0/0» — пары
  «итог секции ↔ построчные результаты» разорваны для 8 секций: в собранном
  логе построчные результаты этих секций отсутствуют (усечение/потеря вывода
  при сборке общего лога, известный дефект f0f30e39 — лимит 64 КБ);
- «unverified identity … treated as fabricated» — наблюдаемые результаты
  нескольких задач, чьи enumeration-сегменты не дошли до коллектора.

Предикат (tasks 1.2–1.4) корректно отказал всему execution'у в reuse —
это требуемое fail-closed поведение: неполная коллекция никогда не даёт
положительное evidence. Эффект не «потерян», а заблокирован известным
дефектом платформенного коллектора.

## Вывод

1. **Физическое сокращение подтверждено измерением**: 12 → 9 acceptance Jobs,
   повторные исполнения тестов 4 → 0, сумма длительностей acceptance 45m54s →
   36m54s (−20%), интервал 46m11s → 38m00s (−18%). Это эффект tasks 1.2/1.3
   (partial coverage + durable dedup) в прод-пути.
2. **Критерий «0 дополнительных acceptance Jobs при полном покрытии suite» не
   достигнут** и не может быть достигнут, пока коллектор больших логов теряет
   per-test строки/enumeration-сегменты (completeness=false). Путь к 0 Jobs
   известен и локализован: восстановить полноту собираемого лога suite
   (f0f30e39), после чего предикат допускает reuse — отдельное изменение,
   не часть 2.1.
3. Fail-closed поведение подтверждено на живом стенде: неполный манифест не
   создал положительного evidence ни в одном из 12 ответов.
4. «Около 36 минут» из старых заявок SDEL по-прежнему не воспроизводится
   stored records — остаётся unverified.

## Uncertainty

- CPU-seconds/memory-time недоступны (телеметрия через MCP отсутствует,
  measurement gap baseline).
- Компиляции внутри pod'ов оценены по длительностям исполнений; pod-тайминги
  совпадают с started/finished records.
- Gate-level reuse (MR с обязательствами) в замере не участвовал — это кейс 2.2.

## Источники

- Suite/acceptance execution records на SHA `65b3d71e` (list/get_validation_execution;
  verification_manifest/verification_result, 2026-12-20).
- Baseline: `docs/ee/ee0-baseline-sdel-2.2.md`; промежуточный after: `docs/ee/ee1-acceptance-after-4.1.md`.
