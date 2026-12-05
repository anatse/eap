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

- [ ] 10.1 Заполнить P0.1 Exit Checklist со статусами и ссылками на evidence
  (раздел 6.9 задания; чек-лист в design.md).
- [ ] 10.2 Представить компактный управленческий отчёт владельцу (раздел 23
  задания): статус, подтвержденное, не подтвержденное, Measurement Readiness,
  программа измерений, бюджет, изменения instrumentation, решения владельца,
  Gate Checklist, рекомендация (READY FOR OWNER REVIEW / PARTIAL / BLOCKED).
- [ ] 10.3 Остановиться на Owner Measurement Readiness Review. Не начинать
  P0.2 без разрешения.
