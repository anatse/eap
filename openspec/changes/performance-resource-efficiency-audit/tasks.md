# План P0.1 — Measurement Readiness

Статус задач: `TODO` → `DOING` → `TESTING` → `TESTED` → `DONE`, plus `BLOCKED`.
Весь change — подготовка программы измерений. Код production runtime не
меняется; instrumentation changes (P0.2) только определяются, не реализуются.
Переход к P0.2 без разрешения владельца запрещён.

## 0. Решения

- [x] 0.1 Базовый commit SHA зафиксирован: `7610c7238` (master),
  ветка `p0-1-measurement-readiness` (Sonnet; без зависимостей;
  доказательство: `git rev-parse HEAD` на чистой worktree; ловушка: в рабочей
  директории лежал uncommitted чужой feature `repository-mirrors` — не touche,
  не вливать в master). Сделано.
- [x] 0.2 Рабочая модель для P0.1 — Sonnet: задача аналитическая,
  развилок с ценой не требует принятия_agentом (все развилки вынесены на
  владельца в разделе «Решения владельца» design.md); Opus не требуется.
- [x] 0.3 Язык артефактов — русский (проса), код/комментарии/коммиты —
  английский (working agreement, openspec/config.yaml).

## 1. Шаг 1 — Актуальный main, соглашение, OpenSpec, наблюдения

- [x] 1.1 Прочитать `AGENTS.md`, `openspec/self-ident.md`,
  `openspec/IMPLEMENTATION_PRINCIPLES.md`, `openspec/project.md`,
  `openspec/specs/agent-working-agreement/spec.md` (Sonnet; без зависимостей;
  доказательство: файлы прочитаны и отражены в этом tasks.md; ловушка:
  AGENTS.md — указатель, правила в спецификации).
- [x] 1.2 Зафиксировать исходный commit SHA `7610c7238` ( базовый main),
  создать ветку `p0-1-measurement-readiness` (см. 0.1).
- [x] 1.3 Проверить актуальность предварительных архитектурных наблюдений из
  задания (раздел 1, коммит `da37b711`) против текущего main:
  - Kubernetes Job на попытку агента, а не на вызов инструмента — подтверждено
    (`apps/agent-controller/src/lib.rs:1961` `imagePullPolicy: IfNotPresent`,
    один Job на run);
  - Worker со своим agent loop, несколько model/tool call в одной среде —
    подтверждено (`apps/agent-controller/src/worker.rs`, цикл + checkpoint);
  - Локальные файловые операции и команды в workspace — подтверждено
    (emptyDir `/workspace`, `worker.rs`);
  - Checkpoint delta относительно Git HEAD, не полный репозиторий —
    подтверждено (`apps/server/src/agent_checkpoints.rs`, артефакты + манифест,
    `worker.rs` `checkpoint_changes`);
  - Managed Job закреплённый image digest + `IfNotPresent` — подтверждено
    (`lib.rs:1961-1962`);
  - AgentRuntime SPI существует — подтверждено (`crates/adapter-contracts`,
    `AgentRuntime`, не используется production, ADR-V2-004);
  - Context Fabric, Harness Token Economy, Agent Observability, Agent Work
    Continuity реализованы — подтверждено (спеки `agent-observability`,
    `agent-run-journal`, `harness-token-economy`, `agent-work-continuity`);
  - Освобождение среды при ожидании человека/зависимости/внешней операции —
    подтверждено (lifecycle contract, `waiting_external_operation`).
  Доказательство: строки кода и спеки приведены в design.md.
- [ ] 1.4 Записать, какие наблюдения подтверждены, а какие остались гипотезами
  (раздел «Что не подтверждено» design.md).

## 2. Шаг 2 — Архитектурный аудит и инвентаризация оптимизаций

- [ ] 2.1 Построить карту жизненного цикла
  `Task → Dispatch → Claim → Run → Job → Checkout → Context → Model/Tool Loop → Build/Test → Checkpoint/Wait → Resume → Evidence → Acceptance`
  с компонентом, состоянием, телеметрией, затратами, блокировками, ограничениями
  и способами подтверждения на каждый переход (design.md, раздел «Карта
  исполнения»).
- [ ] 2.2 Инвентаризация предварительных оптимизаций (раздел 6.2 задания):
  для каждого предложения статус IMPLEMENTED / PARTIALLY IMPLEMENTED /
  NOT IMPLEMENTED / CONTRACT CONFLICT / NOT APPLICABLE / UNKNOWN с ссылками на
  код и спеки (design.md, раздел «Инвентаризация»).
- [ ] 2.3 Проверка REQ-MAE-002 и REQ-MAE-009 из
  `openspec/changes/archive/2026-11-12-managed-agent-execution/unbuilt-requirements.md`
  (источник отсутствует в репозитории — зафиксировать как неиспользуемый;
  состояние требований определить по принятым capability и design.md).

## 3. Шаг 3 — Источники наблюдаемости и Measurement Inventory

- [ ] 3.1 Инвентаризировать существующие источники наблюдения по приоритету
  (§7.1 задания): телеметрия EAP, Agent Run journals/events, Model Gateway
  usage и admission, Kubernetes/kubelet/container runtime, ОС/cgroups,
  PostgreSQL и blob storage, внешние benchmark скрипты, изменения
  production-кода (design.md, раздел «Источники наблюдения»).
- [ ] 3.2 Составить Measurement Inventory для обязательных метрик (§10 задания):
  идентификатор, исследовательский вопрос, источник данных, единица,
  способ получения, точность, ограничения, частота, корреляция, доступность,
  стоимость, воспроизводимость (design.md, раздел «Measurement Inventory»).
- [ ] 3.3 Разделить метрики на обязательные / диагностические /
  дополнительные; каждая обязательная — связано с исследовательским вопросом и
  последующим решением.

## 4. Шаг 4 — Instrumentation Gap Register

- [ ] 4.1 Для каждого отсутствующего измерения зафиксировать gap: идентификатор,
  недоступную метрику, исследовательский вопрос, сценарий, влияние на
  достоверность, альтернативные источники, минимальный способ устранения,
  затраты и риски (design.md, раздел «Instrumentation Gap Register»).
- [ ] 4.2 Для каждого gap принять решение FIX / ACCEPT / DROP SCENARIO.
  Критические gaps — без устранения которых невозможно ответить на обязательный
  исследовательский вопрос.
- [ ] 4.3 Подтвердить доступность метрик применительно к реальному
  исследовательскому стенду; не считать метрику доступной только по наличию
  в Kubernetes.

## 5. Шаг 5 — Pre-registered benchmark protocol, fixtures, приёмка

- [ ] 5.1 Определить исследовательские вопросы и проверяемые гипотезы
  (pre-registration, раздел 6.7 задания).
- [ ] 5.2 Подготовить benchmark fixtures для классов Coding-задач D1–D3:
  исходный commit SHA, размер и структура репозитория, постановка, область,
  ожидаемый результат, инструменты, toolchain, build/test commands,
  acceptance criteria, порядок восстановления, ресурсы, стоимость прогона,
  источники вариативности (design.md, раздел «Fixtures»).
- [ ] 5.3 Определить первичные и диагностические метрики, правила статистического
  анализа (α = 0.05, мощность ≥ 80% как ориентиры), политику недетерминизма
  модели, независимые acceptance criteria, Quality Regression Guard
  (раздел «Метрики и анализ»).
- [ ] 5.4 Подготовить cache state matrix (ABSENT / PRESENT_UNPACKED и др.,
  раздел 9 M).
- [ ] 5.5 Определить процедуру проверки instrumentation overhead (§7.3).

## 6. Шаг 6 — Объёмы измерений, бюджет, stop-loss

- [ ] 6.1 Первоначальные и максимальные размеры выборок для пилота и основного
  baseline (по 3 пилот-прогона на D1–D3, 5 парных сравнений cold/warm).
- [ ] 6.2 Бюджет с жёсткими потолками: денежные расходы, input/output токены,
  model calls, end-to-end runs, component runs, время стенда, вычислительные
  ресурсы, инженерное время, календарный срок (design.md, раздел «Бюджет»;
  таблица раздел 23.6 задания).
- [ ] 6.3 Stop-loss и правила остановки; условие сохранения raw measurements при
  остановке (раздел 13 задания).

## 7. Шаг 7 — Минимальные instrumentation changes (не реализовывать)

- [ ] 7.1 Для каждого необходимого изменения instrumentation зафиксировать:
  проблема, компоненты, ожидаемая полезность, минимальный scope, риск, способ
  проверки, конфликт с другими changes (design.md, раздел «Необходимые
  изменения instrumentation»).
- [ ] 7.2 Проверить соответствие приоритету источников наблюдения (§7.1): не
  разворачивать новую подсистему мониторинга, если существующих достаточно.
- [ ] 7.3 Допустимые накладные расходы: ≤ 2% CPU-seconds, ≤ 5% wall-clock
  D2, без необоснованного роста памяти/I/O/журналов.

## 8. Шаг 8 — Карта пересечений с System Development Context

- [ ] 8.1 Подготовить карту пересечений по модулям и контрактам
  (Agent Controller, Worker, Agent Context, Workspace, MCP contracts, Change
  Identity, Snapshot, Checkpoint, Agent Run, Evidence, SQL migrations, REST API,
  frontend, lifecycle contracts) (design.md, раздел «Интеграция»).
- [ ] 8.2 Предложить порядок интеграции: исследовательские артефакты могут
  разрабатываться параллельно; production instrumentation, затрагивающая
  конфликтующий модуль, ждёт интеграции System Development Context или решения
  Project Owner (раздел 19 задания).

## 9. Шаг 9 — Единый OpenSpec change и Draft PR

- [ ] 9.1 Собрать единый change `performance-resource-efficiency-audit` со
  структурой §20 задания (proposal, design, tasks, scope, specs, evidence).
- [ ] 9.2 Зафиксировать задачи P0.1–P0.4, зависимости и контрольные точки.
- [ ] 9.3 Подготовить Draft PR (не сливать самостоятельно — слияние только
  человеком, openspec/config.yaml §8). Открытие MR — через владельца/MCP с
  трейсом (Agent Run +采用тая задача).

## 10. Шаг 10 — P0.1 Exit Checklist

- [x] 10.1 Заполнен P0.1 Exit Checklist со статусами и ссылками на evidence
  (design.md §17). Статус: критерии 1–7, 9–16, 18–20 — PASS; критерии 8
  (фикстуры) и 17 (бюджет P0.2–P0.3) требуют решений владельца → Gate не
  пройден полностью; P0.1 принят частично.
- [x] 10.2 Подготовлен компактный управленческий отчёт владельцу (раздел 23
  задания) — в design.md §P0.1R (итоговая рекомендация: PARTIAL — REQUIRED DECISIONS).
- [x] 10.3 Остановлено на Owner Measurement Readiness Review. P0.2 не начинать
  без разрешения.

## 11. P0.1R — Readiness Completion (Owner Review замечания 1–11)

- [x] 11.1 Идентичность репозитория зафиксирована (design.md §P0.1R.1, proposal.md):
  canonical dev repo `ssh://git@127.0.0.1:2233/unclaimed/enterprise-git-platform.git`
  (origin); ветка `master`; base `7610c7238`; head `ee63298a3`; публичный GitHub
  `anatse/eap` (`main`) не содержит эти коммиты; зеркалирование не менялось;
  чужой feature `repository-mirrors` не затронут.
- [x] 11.2 REQ-MAE-002 / REQ-MAE-009: происхождение документа установлено
  (публичный GitHub da37b711; локально архивная папка отсутствует); состояние
  механизмов по коду и specs зафиксировано (DispatchMode lib.rs:1339; часть
  требований не реализована → NOT IMPLEMENTED как целое); требования не возвращены
  в normative specs автоматически (design.md §4).
- [x] 11.3 Минимальная read-only диагностика стенда проведена через MCP
  (исторические Agent Runs, журнал, чекпоинты): Measurement Availability Register
  заполнен с фактическими результатами проверки; BLOCKED/GAP отмечены там, где нет
  stand access (K8s/cgroups/checkout/image pull/CFS throttling/ресурсы) (design.md §5.2).
- [x] 11.4 Инструментационные gaps повторно классифицированы (классы A/B/C) и
  решения FIX / ACCEPT / DROP SCENARIO уточнены (design.md §6); начальный baseline
  без production changes обоснован.
- [x] 11.5 Конкретные фикстуры D1–D3 зафиксированы с commit `7610c7238`
  (изолированные клоны, production-репозитории не изменяются) — design.md §8;
  pinning не откладывается до платного пилота.
- [x] 11.6 Pre-registration и Sampling Plan зафиксированы до baseline
  (design.md §7, §13); максимальные размеры выборки не перенесены на P0.2.
- [x] 11.7 Бюджет P0.2–P0.3: три варианта (Economy / Balanced / Extended) с
  плановыми и максимальными пределами; рекомендован Balanced; формула расчёта
  денежных расходов при неизвестном тарифе (design.md §12).
- [x] 11.8 Решения владельца зафиксированы (принято и требующее утверждения)
  (design.md §16).
- [x] 11.9 Полный P0.1 Exit Checklist §6.9 со статусами PASS/FAIL/BLOCKED/N/A
  и evidence ссылками (design.md §17).
- [x] 11.10 Бюджет P0.1R: один сеанс ≤ 4 инж. часов, без платных серий и production
  изменений (design.md §18).

## 12. Решение владельца (Final Measurement Readiness Review)

Документальная и архитектурная части P0.1/P0.1R принимаются (ACCEPTED).
P0.2a — Measurement Setup — GO. Production instrumentation — HOLD. Платные
benchmark-серии — HOLD до утверждения бюджета. P0.3 full baseline — HOLD.
Оптимизации O1–O7 — HOLD. Local Runtime — OUT OF SCOPE.

Полный Measurement Readiness Gate остаётся условным до фиксации конкретных
fixtures, исполнимого бюджета и доступности необходимых источников измерений.
Новый этап P0.1R2 не создаётся; архитектурный аудит не повторяется.

## 13. Подготовка к Draft MR/PR (write trace установлен, MR не открыт агентом)

- [x] 13.1 Ветка `p0-1-measurement-readiness` готова к открытию Draft MR/PR
  (Head `ee63298a3`, base `7610c7238`; push в канонический origin разрешён
  владельцем; слияние не выполнять самостоятельно).
- [x] 13.2 EAP write trace установлен через MCP (не обходить требования Agent Run
  и принятой задачи):
  - operations change: `440f8f5b-8be2-4c7c-be00-1a8a6e17ac4d` (ensure_operations_change);
  - задача: `4e6b8c0f-73c4-4b82-82f8-5dd4856eea7f` (create_task, status=done);
  - Agent Run: `ebfc998b-8b57-4150-991d-94e3307a19ea` (create_agent_run, status=created,
    harness=opencode, gateway_mode=shadow).
  Trace используется для открытия Draft MR (task done, run created — согласованно).
- [x] 13.3 Открытие Draft MR/PR в master — через MCP `open_merge_request` с трейсом:
  agent_run_id=`ebfc998b-8b57-4150-991d-94e3307a19ea`,
  repository_change_id=`440f8f5b-8be2-4c7c-be00-1a8a6e17ac4d`,
  agent_task_id=`4e6b8c0f-73c4-4b82-82f8-5dd4856eea7f`.
  MR id: `920c7d2f-79ed-4906-ab90-18d04e512eb7` (is_draft=true).
  Слияние — только человеком (владелец/ревизор); агент не сливает свой MR.

## 14. Программа измерений (принята владельцем)

Общая программа сценариев A–M принята. Economy — первая исследовательская волна;
Balanced — резерв для обоснованного расширения после пилота; Extended — DEFER.
Приоритет первой волны:
1. Исторические Agent Runs и имеющаяся телеметрия.
2. Idle resource efficiency (при наличии stand access).
3. Short Explore.
4. OpenSpec Proposal.
5. Репрезентативные Coding-задачи (D1–D3).
6. Cold/warm startup.
7. Checkpoint/resume и независимые tool operations.
Остальные сценарии — при наличии измерительного вопроса, ресурсов и бюджета.

## 15. Бюджет пилота (Economy как предварительный верхний ориентир)

- model calls: не более 120;
- end-to-end runs: не более 15;
- component runs: не более 12;
- replay runs: не более 5;
- CPU-hours: не более 4;
- memory-time: не более 8 GiB·ч;
- время стенда: не более одного дня;
- инженерное время первой волны: не более 8 часов;
- календарный срок: не более 5 дней.
Значения не являются разрешением расходовать средства; до запуска платного пилота
дополнить бюджет (input/output tokens, cached token accounting, model deployments,
реальные тарифы, расчётная и максимальная денежная стоимость, стоимость одного run,
stop-loss).

## 16. P0.2a Measurement Setup — выполнено (GO владельцем)

- [x] 16.1 Конкретные фикстуры D1–D3 зафиксированы с коммитом `7610c7238`
  (изолированные клоны, production-репозитории не изменяются) — design.md §8.
- [x] 16.2 Независимые приёмочные проверки для D1–D3 — design.md §8a;
  скрипт проверки D1 `scripts/bench/verify_openspec_schema.py`.
- [x] 16.3 Рабочие benchmark scripts:
  `scripts/bench/p02a_collect.py` (сбор статистики из raw-дампа `list_agent_runs`),
  `scripts/bench/p02a_manifest.py` (environment manifest по §8.2),
  `scripts/bench/p02a_smoke.sh` (бесплатный smoke check).
- [x] 16.4 Evidence бесплатного smoke check: пройден (collector + manifest +
  валидация, exit 0; нет MCP/сети/production-изменений/затрат).
  Статистика сохранена в `tmp/p02a_historical_runs_stats.json` (run_time smoke).
- [x] 16.5 Фактические данные исторических Agent Runs:
  `evidence/measurements/historical_runs_summary_2026-12-05.md` (200 runs:
  created 12 / running 4 / completed 27 / cancelled 144 / failed 13;
  средняя длительность completed ~14 406 с; токены 1/200, стоимость 0/200;
  журналы исторических runs пустые).
- [x] 16.6 Проверенная доступность источников измерений — design.md §5.2
  (Measurement Availability Register): CONFIRMED / SOURCE_EXISTS / BLOCKED / GAP.
  G6 (реальные ресурсы K8s/cgroups) — основной инфраструктурный блокер.
- [x] 16.7 Исполнимый бюджет Economy Pilot — design.md §12 (вариант Economy как
  верхний ориентир: model calls ≤120, e2e ≤15, component ≤12, replay ≤5,
  CPU-hours ≤4, memory-time ≤8 GiB·ч, стенд ≤1 день, инж. время ≤8 ч, календарь ≤5 дней).
- [x] 16.8 Максимальные token/model-call лимиты и денежный потолок — design.md §12;
  денежные расходы по формуле (тариф неизвестен — параметр не выдуман).
- [x] 16.9 Окончательный Sampling Plan первой волны — design.md §13.
- [x] 16.10 Конкретный запрос на недостающий read-only доступ к стенду —
  дизайн.md §6 (G6 BLOCKED); формулировка запроса владельцу подготовлена.
- [x] 16.11 Окончательные блокеры и рекомендация для платного пилота:
  БЛОКЕРЫ: G6 (нет read-only доступа к K8s/cgroups/container runtime —
  design.md §6a, запрос владельцу подготовлен); каталог моделей пуст —
  нет деплоев и тарифов, денежный потолок невозможно рассчитать без
  владельца; токены/стоимость не записаны исторически (0/200 runs с cost).
  Рекомендация для платного пилота: **BLOCKED** до (а) утверждения владельцем
  денежного бюджета и stop-loss, (б) предоставления read-only доступа к стенду
  или принятия INCONCLUSIVE по ресурсной метрике, (в) подтверждения model
  deployments и тарифов. Бесплатная часть P0.2a (исторические runs, базовые
  скрипты, фикстуры) готова и может идти независимо.

## 17. P0.3a Free Component Baseline — выполнено (GO владельцем)

Приоритет смещён на Managed Agent Effectiveness / Failure Analysis (Owner Clarification).

- [x] 17.1 Раздельная статистика External vs Managed:
  managed 1 / external 199 / unknown 0 (n=200) — evidence/managed-agent-effectiveness-analysis.md.
- [x] 17.2 Классификация cancelled (144): 143 «never started» (abandoned_created, lifecycle
  sweep ~24–38 ч), 1 UNKNOWN; 0 started-then-cancelled. Это не неудачи агентов.
- [x] 17.3 Managed run analysis: единственный managed run `ab9e762d` — completed,
  explore, 10 с, deepseek-v4.1-flash-1017, tokens 5352/326, успех. Форензика
  недоступна (get_agent_run/journal → 404) → gap G7.
- [x] 17.4 Матрица причин отказов external (13 failed): ENVIRONMENT_FAILURE /
  TOOL_UNAVAILABLE / AUTHORIZATION (AI review off, ревьюеры, процесс) — CONFIRMED;
  TASK_DECOMPOSITION / BUILD_TEST_FAILURE (proposal check) — PROBABLE. См. analysis §4.
- [x] 17.5 Объяснение пробелов telemetry: `add_terminal_usage` пишет токены только при
  `known_usage_count>0`; внешние харнессы не передают usage/cost (по владельцу);
  managed run удалён ретенцией. Не дефект EAP автоматически. См. analysis §4a.
- [x] 17.6 Context Fabric: единственный managed run journal недоступен → INCONCLUSIVE,
  gap G7. Без evidence недостаточность контекста не утверждается.
- [x] 17.7 Harness/model: external completed показывают успешные инженерные стадии;
  разделение harness/model без журналов невозможно. См. analysis §6.
- [x] 17.8 Explainability: UI/API даёт статус/outcome/summary, но не стадию/tool calls/
  контекст managed run (n=1, журнал недоступен). Gap зарегистрирован. См. analysis §7.
- [x] 17.9 Сравнительные fixtures (D2 — фикс task_line red→green; D3 — scope.yaml
  validator + xtask) — design.md §8; не содержат готового решения external run.
- [x] 17.10 Free component baseline measured: cold `cargo check -p spec` 47.88 с vs
  warm 1.02 с; git clone --depth 1 (1.3 GB) 9.78 с; `cargo test -p spec` 1 m 31 с
  (131 passed, 1 pre-existing red `task_line`) — evidence/component-baseline-2026-12-05.md.
- [x] 17.11 Найден pre-existing red test `task_line::every_real_line_with_a_dependency_clause_yields_dependencies`
  на чистом master — зафиксировано; D2 использует его как мишень.
- [x] 17.12 Read-only stand diagnostic script: `scripts/bench/stand-diagnostics.sh`
  (kubectl get/describe/logs/top/metrics; без write/RBAC/Secrets/cluster-admin/cache deletion).
- [x] 17.13 Минимальный план диагностических прогонов для отдельного Owner GO —
  analysis §11 (калибровочный managed run после подключения deployment). Не запускался.
- [ ] 17.14 Следующий отчёт владельцу (10 пунктов) — формируется по завершении P0.3a.

## 18. Managed Calibration Preparation — выполнено (Owner GO)

- [x] 18.1 Статус MR: merged владельцем (`1c0203f1`), ветка `p0-3a-calibration-prep` от origin/master.
- [x] 18.2 Целевой поиск managed runs: окно `list_agent_runs` упирается в 200, `offset`
  игнорируется; 1 managed run в окне; нет в других репо; наблюдалась нестабильность
  (OK → транзиентный 404 → выпадение из окна). Исторические managed runs вне окна
  недоступны — см. evidence/calibration-preparation.md §2.
- [x] 18.3 Инструкция владельцу по регистрации deployment (UI/API, без придуманных
  элементов; ключи только в секретное поле) — calibration-preparation.md §3.
- [x] 18.4 Диагностический Coding fixture D2 (task_line red→green на `7610c7238`) —
  calibration-preparation.md §4.
- [x] 18.5 План запуска — calibration-preparation.md §5.
- [x] 18.6 Diagnostic Evidence Contract (12 пунктов, capture-during-run) — §6.
- [x] 18.7 Предлагаемые ограничения калибровочного run — §7.
- [x] 18.8 Lifecycle finding (abandoned_created, sweep новее базы) — §9.
- [x] 18.9 Оставшиеся блокеры — §8.
- [ ] 18.10 Один диагностический managed run — HOLD до Owner GO и утверждения денежного потолка.

## 19. Existing Deployment Resolution & Findings (Owner GO)

- [x] 19.1 F1 — ПЕРЕКЛАССИФИЦИРОВАНО: это ошибка использования MCP, НЕ архитектурный
  дефект EAP. Владелец дал org id «Unclaimed» = `71bfb26b-71d2-48c4-aa13-3eba67e0517c`;
  `list_model_catalog` читает 45 сущностей **без Admin** (просмотр прав не требует).
  Ошибки: неверный org scope (системная `0411f04d…` вместо org репозитория), неверная
  трактовка пустого ответа, неверная трактовка «not authorized» как требование Admin
  на просмотр, лишние циклы Owner Review. Документация/tool-описания недостаточны для
  discoverability org scope («administers» ≠ admin; org id репозитория не выводится
  MCP) — наблюдение, реализацию не инициировать. Effective Execution Configuration
  Discovery — предварительная гипотеза.
- [x] 19.2 F2 (потолок `list_agent_runs` 200, offset игнорируется).
- [x] 19.3 F3 (нестабильная доступность journal исторического managed run: OK→404→выпадение).
- [x] 19.4 Версия живой платформы `acf2c34d` (schema 0252) и fixture SHA `7610c7238`.
- [x] 19.5 Execution Configuration получен через MCP (org `71bfb26b…`): deployment
  `ab-flash-compiled` v17 / `deepseek-v4-flash` v11 / `ab-flash-legacy` v7
  (model_id `deepseek-v4.1-flash-1017`, provider `deepseek`,
  `base_url https://ai.starimg.ru/v1`, external; caps tool_calling/streaming;
  `max_output_tokens:null`, `token_limit:null`, output cap `max_tokens`;
  context window в теле отсутствует; provider live model-list недоступен).
  Coding-профили: `ab-coding-compiled` v5, `openai-compatible-coding-worker` v73,
  `ab-advisor-off` v2 (deadline 1800s, max_model_rounds 32–48, max_tool_calls
  256–384, max_attempts 3). Runtimes и mapping к deployment зафиксированы.
- [x] 19.6 D2 scope уточнён (менять только код извлечения зависимости; тест неизменен).
- [x] 19.7 Декларативные owner-лимиты 30/80/0-retries не обеспечиваются профилем
  (реально 32–48 раундов, 256–384 tool calls, 3 attempts); token budget выключен.
- [x] 19.8 Capture-during-run проверено.
- [x] 19.9 Карточка первого запуска — calibration-findings-and-first-run-card.md §8.
- [x] 19.11 Assignment: единственный — profile `openai-compatible-coding-worker` v73,
  repo `d3b25498…` = `showcase-session-auth`. Алгоритм `assignment_allows` (org-изоляция;
  profile+version+scope; пустой каталог=allow-all; иначе deny>allow, default false).
  У `enterprise-git-platform` assignment нет → managed-dispatch заблокирован.
- [x] 19.12 Предложены варианты run: A — на `showcase-session-auth` с эквивалентным
  D2 (рекомендуется, без изменения конфигурации); B — назначить профиль на
  `enterprise-git-platform` (HOLD); C — другой repo с assignment.
- [ ] 19.10 Один платный managed Coding run — HOLD до: выбора варианта (A/B/C),
  тарифа для денежного потолка, согласования реальных лимитов, финального Owner GO.

## 20. Dispatch & Harness Failure Analysis (Owner GO)

- [x] 20.1 Безопасность: task `e5a11858` переведена в `in_progress` (claimed) через
  `claim_task` → не в open-списке, авто-dispatch исключён. `cancel_task` требует
  человека (Owner Action). Конфигурация benchmark сохранена.
- [x] 20.2 Причина отсутствия dispatch — CONFIRMED: dispatch-offer SQL требует
  skill tag `coding`/`explore`/`propose`/`agent:*`/`product-process-profile:*`;
  у задачи `skill_tags` пусты → никогда не предлагалась. Это первый несостоявшийся
  переход (eligibility), не controller liveness, не admission, не Job.
- [x] 20.3 Минимальная read-only диагностика controller для владельца (namespace
  `platform-dev`, deploy `agent-controller`, /healthz, env ENABLED/MODE/interval/
  Kafka/бase URL; лидер-выборы через DB-аренды) — в evidence §2.
- [x] 20.4 Статистика 30 showcase managed runs: 2 completed_with_MR, 11 waiting_human
  (риск, не провал), 9 test_not_red, 5 recovery Job failed, 1 needs_clarification,
  2 cancelled. Не экстраполировать; негативные тесты ≠ неудача агента.
- [x] 20.5 Реальные test_not_red: «evidence test X was green before the edit» (7),
  «write_test stage named no evidence test» (2); журнал — реальные правки + cargo test.
- [x] 20.6 Карта Write Test/Prove Red (15 вопросов) — evidence §5. Red→green инвариант
  сохранён; harness корректно отклоняет некачественный result.
- [x] 20.7 Причины отказов с evidence/уверенностью: MODEL_CAPABILITY/instruction
  (PROBABLE), TASK_DEFINITION (CONFIRMED), ENVIRONMENT_FAILURE recovery Job
  (CONFIRMED), waiting_human (риск-гейт, CONFIRMED).
- [x] 20.8 T1 fixture пригоден (showcase session-auth; baseline red по инспекции;
  oracle `.platform/verify.yaml` отделён от evidence-теста; команды
  `cargo test -p agent-showcase <name> -- --exact`). D2 сохранён для след. уровня.
- [x] 20.9 T1 = Managed Coding without Advisor; benchmark-профиль отличается от
  штатного (advisor off, max_attempts 1, image mwa-loc) — не эквивалентен.
- [x] 20.10 Token budget: строгий stop-loss НЕ доказан (verify: приблизительная
  квота, output cap провайдером не подтверждён; settle может превысить резерв).
  Остаточный риск + варианты ограничения — evidence §9. Paid run HOLD.
- [ ] 20.11 Минимальное действие для первого run: решение по остаточному риску бюджета;
  создать dispatch-задачу со skill_tags ["coding"], open, без intent; capture-during-run.

## 21. T1 Managed Coding run — выполнен (один, остановлен на waiting_human)

- [x] 21.1 Безопасность: старый task `e5a11858` — `in_progress` (claimed, не dispatchable).
  Новый единственный task `ec66b201-f590-4a7c-9f0f-bb2fcced57af`, `skill_tags:["coding"]`,
  open.
- [x] 21.2 Независимый baseline RED воспроизведён ДО запуска (reviewer cargo test:
  `expired_session_is_rejected` FAILED, `current_session_is_accepted` ok; SHA
  `dae69aa…`, oracle `.platform/verify.yaml` image `b07d31a0…`).
- [x] 21.3 Dispatch состоялся: run `2df0fb10-7…`, attempt 1, latency ~4 с. НО выбран
  **v73 + deepseek-v4-flash v11 (token_limit null) + advisor ON**, а не bench-профиль
  → **отклонение от утверждённой конфигурации** (F9: controller feed не увидел новые
  catalog-сущности). Это зарегистрировано; эксперимент не соответствует T1-bench.
- [x] 21.4 Стадии пройдены (write_test→prove_red→plan→edit→verify rank2 tiers2→classify);
  16 model calls, 18 tool calls, 1 advisor call; изменены `src/auth/session.rs`+`Cargo.lock`;
  финал `is_valid = expires_at>=now` + evidence test `rejects_expired_session`.
- [x] 21.5 Независимый acceptance на финальной реализации: **2 passed, 0 failed (GREEN)**.
  Engineering Outcome PASS; Diagnostic Outcome FAIL (не bench-конфигурация).
- [x] 21.6 Остановка на `waiting_human` (риск-гейт MEDIUM, auth-изменение) — по
  stop-условию; не обходился. Запросить у владельца решение по риск-гейту.
- [x] 21.7 Findings F5–F9 зарегистрированы (без реализации):
  evidence §12.
- [ ] 21.8 Корректный T1-bench требует: дождаться feed-синхронизации/подтверждения,
  что dispatch выбирает `bench-calib-coding`, затем один run. Доп. прогоны — HOLD.

## 22. T1-Observed review (Owner): advisor, F9a/F9b, risk-gate package

- [x] 22.1 Advisor analysis: advisor-write_test (deepseek-v4-pro-0813), 231 tokens
  (prompt 152 + completion 79), credit 0.06; совет совпал с реализованным
  `rejects_expired_session`; ассоциация, не причинность. Config не менял.
- [x] 22.2 F9a (Catalog Feed Propagation): server-side bench-сущности валидны
  (созданы 17:23, dispatch 17:34); controller использовал снапшот/кэш feed без
  bench (PROBABLE; selection_explanation/логи недоступны через MCP). Рестарт не
  считать обязательным.
- [x] 22.3 F9b (Execution Configuration Mismatch): нет pin runtime/deployment,
  нет preflight до первого model call, нет блокировки fallback. Предложено
  Execution Configuration Pinning & Dispatch Preflight (не реализовывать).
- [x] 22.4 Risk-gate package владельцу (diff, REQ, equality semantics, RED/GREEN,
  oracle неизменен, причина MEDIUM, действия после approval, attempts, доп. calls,
  лимиты). Approval НЕ выполнял.
- [x] 22.5 Safety: e5a11858 in_progress (claimed, не eligible); ec66b201 in_progress,
  run waiting_human, attempt 1, новых eligible tasks нет; bench config сохранён.
- [ ] 22.6 Repeat T1 (bench config) — подготовить, но не запускать до доказанной
  feed-актуальности и preflight effective config. Доп. прогоны HOLD.

- [x] 19.13 Token budget feasibility (owner: 1M total, 1 attempt, 1800s): per-run
  token budget в платформе НЕТ; бюджет — per-deployment token window
  (`token_limit`+`token_window_seconds`). У существующих deepseek-деплойментов
  `token_limit: null` → cap нет. Техническое обеспечение 1M возможно только через
  **выделенный benchmark-deployment** (token_limit=1M, окно≥1800, max_output_tokens
  задан) + изолированный профиль (max_attempts=1, advisor off — иначе advisor
  списывает пакет вне окна) + runtime + benchmark-only assignment.
  `create/update/verify` требуют Org Admin — токен Admin org `71bfb26b…` (list_agent_profiles
  отработал). Риск: verify делает реальный вызов; `list_provider_models` → endpoint
  unreachable (chat доступность не подтверждена).
- [x] 19.14 Блокер, не решаемый через MCP: **нет инструмента создания репозитория**
  (`ensure_system_for_repository` только регистрирует существующий). Нужен benchmark-
  репозиторий от владельца (UI/REST POST /repos) или явное указание существующего
  не-production репо (showcase-session-auth уже с assignment). До этого run не запускается.
- [x] 19.15 Owner: benchmark repo = `showcase-session-auth` (`d3b25498…`), head
  `dae69aa…`. Fixture: `src/auth/session.rs` stub `is_valid()->true`; REQ-AUTH-001.
- [x] 19.16 Создан изолированный benchmark env (org `71bfb26b…`, существующие не менялись):
  deployment `bench-calib-deepseek-v4-flash` (token_limit 1 000 000, window 3600,
  max_output_tokens 16000, verify PASS, usage 303/37); profile `bench-calib-coding`
  (max_attempts 1, deadline 1800, advisor off); runtime priority 200; assignment
  на showcase. Token budget технически обеспечен (per-deployment window 1M).
- [x] 19.17 Создан task `e5a11858…` в showcase. **БЛОКЕР:** managed controller не
  диспатчит (run не создан; последний managed run 2026-12-04). Перезапуск runtime —
  за владельцем. Managed run не выполнен.
- [x] 19.18 Историческое finding (30 managed runs showcase): большинство failed с
  `test_not_red` («evidence test … was green before the edit» / «write_test stage
  named no evidence test») — COMPLETION_PROTOCOL/TASK_DEFINITION/HARNESS_LOOP,
  PROBABLE. Это причина наблюдения владельца «большинство managed-прогонов неуспешны».


