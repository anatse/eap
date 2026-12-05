# P0.1 — Measurement Readiness: архитектурный аудит и программа измерений

Change: `performance-resource-efficiency-audit`
Этап: **P0.1 — Measurement Readiness** (P0.2–P0.4 в HOLD).
Base SHA: `7610c7238` (master). Head SHA: `d6752f11e`. Ветка: `p0-1-measurement-readiness`.
Язык артефакта: русский. Код, комментарии, коммиты — английский.

---

## P0.1R — Решение Owner Review (Readiness Completion)

Исходное решение владельца: GO на P0.1.
Owner Review (P0.1R): Measurement Readiness Gate **не пройден**. P0.1 принят
частично — в части выполненного архитектурного аудита. P0.2, P0.3, P0.4 остаются
HOLD. P0.1R выполняется в рамках этого change'а (без нового параллельного
change'а). Ограничение P0.1R: один исследовательский сеанс, не более четырёх
инженерных часов, без платных benchmark-серий, без изменения production runtime,
схемы БД, lifecycle contracts и System Development Context.

Не переделывать выполненный аудит; устранять только конкретные замечания
владельца (разделы 1–11 Owner Review).

---

## 1. Исходные данные

Базовый commit проверен: `7610c7238 Merge 'agent/glm/opencode-mcp-faq-20261022' into master`.
Работа ведётся в изолированной worktree от чистого master; в рабочей директории
лежал uncommitted чужой feature `repository-mirrors` — не затронут, не вливается.

Предварительные архитектурные наблюдения из задания (раздел 1, полученные при
анализе коммита `da37b711`) проверены против текущего main. Результат:
подтверждены все семь (см. раздел 4 «Инвентаризация» и раздел 2 «Карта
исполнения»). Ни одно не принималось за доказанную проблему — они служат
только отправной точкой для измерений.

---

## 2. Карта исполнения (исполнительная среда)

Жизненный цикл инженерного изменения:
`Task → Dispatch → Claim → Run → Job → Checkout → Context → Model/Tool Loop → Build/Test → Checkpoint/Wait → Resume → Evidence → Acceptance`

Каждый переход: ответственный компонент, состояние, телеметрия, типичные затраты,
блокировки, ограничения, способ подтверждения.

| Переход | Компонент | Состояние системы | Доступная телеметрия | Типичные затраты | Блокировки | Ограничения | Подтверждение |
|---|---|---|---|---|---|---|---|
| Task → Dispatch | Server (`agent_tasks`, очередь) | задача создана, не претендует | `AgentTaskRepository`, события статуса задачи | задержка очереди | нет профиля/образа, `start_not_before` | один claim на задачу | REST claim → 409 при двойном claim (`agent_tasks.rs:605`) |
| Dispatch → Claim | Worker / контроллер | задача претендует, Job ещё не создан | claim/event, имя претендента | задержка claim | гонка claim (CAS 409) | атомарный claim | `claim_task` атомарный CAS |
| Claim → Run | Agent Controller | run создан, grant выдан | `AgentRun` (статус, `grant_id`, `started_at`, `context_pack_id`) | выдача grant, Context Pack | лимит модели, квота | run в `created` старше 24 ч не считается идущим (`stale-created-runs`) | `agent_runs.rs` (статус, токены, журнал) |
| Run → Job | Agent Controller (`lib.rs`) | Job подан в Kubernetes | манифест Job, `imagePullPolicy: IfNotPresent` | scheduling, image pull, unpack | образ отсутствует в registry, нода | один Job на попытку агента, не на tool call | `lib.rs:1954-1970` (restartPolicy Never, emptyDir `/workspace`) |
| Job → Checkout | Managed Worker (`worker.rs`) | workspace извлечён из Git | события loop (`started`, `checkout_completed`) | Git checkout | размер репозитория, глубина checkout | локальные операции в workspace | `worker.rs` checkpoint цикл |
| Checkout → Context | Worker + agentgw (Context Pack) | контекст собран, инъектирован | `context_pack_id`, `context_pack_manifest_hash` | подготовка контекста | размер контекста, прочитанные документы | Context Pack неизменяем (`REQ-AGENT-SDD-011`) | `agent_runs.rs:48-52` |
| Context → Model/Tool Loop | Worker (`managed_model_turn_for`) | раунды модель ←→ инструменты | run journal (runde, ответ, usage, длительность), Model Gateway ledger | модель, инструменты | бюджет модели, rate limit, лимит истории | аккумуляция историиeach round (REQ-HTE-001 маскирование) | `worker.rs` цикл, `agent-run-journal` REQ-ARJ-002 |
| Build/Test | Worker + Jenkins/локальный executor | сборка и валидация | длительность build/test, `.platform/tasks.yaml` | компиляция, тесты | сбой сборки, отсутствие Jenkins конфига | один образ валидации на задачу | `repository-build-tasks` REQ-RBT |
| Checkpoint/Wait | Worker + Checkpoint Storage (BlobStore) | состояние сохранено, среда освобождена при ожидании | checkpoint id, манифест, артефакты, `expires_at` | publish/restore, объём данных | размер > бюджета, BlobStore недоступен | Checkpoint delta rel HEAD, не полный репо | `agent_checkpoints.rs` (MAX_CHECKPOINT_BYTES 64 MiB, RETENTION 30 дн.) |
| Resume | Worker + контроллер | попытка возобновлена из лучшего чекпоинта | `get_best_checkpoint`, `CheckpointRestored` | restore, повторная подготовка контекста | чекпоинт на другой базовый коммит | fencing старой попытки, отсутствие двойного исполнения | `worker.rs` `restore_best_checkpoint` |
| Evidence → Acceptance | Server + независимая приёмка | run завершён, evidence полные | outcome, summary, `input_tokens`, `output_tokens`, `reported_cost_micros`, `usage_source` | валидация evidence | неполный журнал, секреты в телеметрии | self-отчёт хаверса, не вычисление платформы | `agent_runs.rs:56-66`, REQ-AOBS-003, REQ-ARJ-003 |

Примечание: время ожидания человека отдельно от технического ожидания
(раздел 10.7 задания).

---

## 3. Инвентаризация существующих оптимизаций (раздел 6.2)

Статусы: IMPLEMENTED / PARTIALLY IMPLEMENTED / NOT IMPLEMENTED /
CONTRACT CONFLICT / NOT APPLICABLE / UNKNOWN.

| # | Предложение | Статус | Обоснование (код / спека) |
|---|---|---|---|
| 1 | Локальное выполнение инструментов | IMPLEMENTED | Shell и Git команды в workspace (`worker.rs`, emptyDir `/workspace`); MCP read/write через шлюз (`crates/agentgw`) |
| 2 | Повторное использование worker в рамках попытки | IMPLEMENTED | Собственный agent loop worker'а, несколько model/tool call в одной среде (`worker.rs`) |
| 3 | Streaming model responses | PARTIALLY IMPLEMENTED | Model Gateway пропускает поток байтами (`apps/model-gateway/src/lib.rs`); поток клиента закрывается до сверки usage |
| 4 | Управление tool-call history | PARTIALLY IMPLEMENTED | История в раундах журнала (`REQ-ARJ-002`), маскирование完成ных read-only (`worker.rs:108`, только coding-цикл) |
| 5 | Ограничение размера контекста | NOT IMPLEMENTED | Нет жесткого лимита/contexte window в коде; есть `history_max_chars` (опционально) |
| 6 | Compaction | NOT IMPLEMENTED | Нет суммаризации/уменьшения истории моделью (harness-token-economy: отказ/отсрочка) |
| 7 | Lazy context retrieval | PARTIALLY IMPLEMENTED | Context Pack инжектируется; чтения файлов страницами ~50 строк / 3 КБ (`worker_explore.rs:301`) |
| 8 | Checkout depth | UNKNOWN | Не найдено в коде; требует проверки |
| 9 | Image caching | IMPLEMENTED | Закреплённый image digest + `imagePullPolicy: IfNotPresent` (`lib.rs:1961-1962`) |
| 10 | Кэширование build dependencies | NOT IMPLEMENTED | Нет общих кэшей зависимостей в коде; `.platform/tasks.yaml` один общий image на задачу (`REQ-RBT`) |
| 11 | Checkpoint deltas | IMPLEMENTED | Checkpoint хранит изменения rel Git HEAD (артефакты + манифест, `checkpoint_changes`) |
| 12 | Retry / backoff | PARTIALLY IMPLEMENTED | Retry слоты (STS-D12), модель rate limit pause (`agent-coding-iteration` MLC1-5), ограниченная фоновая работа (`REQ-MAE-009`) |
| 13 | Bounded reconciliation | PARTIALLY IMPLEMENTED | Один семафор на startup-обходы (`REQ-OPS-007`), без весового учёта стоимости обходов |
| 14 | Idle resource efficiency | IMPLEMENTED (сервер) | REQ-OPS-001…011 (producer-топология, idle-бюджет, outbox, backfill, diff-бюджет); агентская среда — не измерена |
| 15 | Освобождение среды при ожидании | IMPLEMENTED | Lifecycle contract, `waiting_external_operation`, run в `waiting_human` слота не держит |

Не предлагать повторную реализацию уже существующих механизмов (раздел 6.2 задания).

---

## 4. REQ-MAE-002 и REQ-MAE-009 (раздел 6.3)

### 4.1 Происхождение требований и причина отсутствия документа

Исходный источник из задания —
`openspec/changes/archive/2026-11-12-managed-agent-execution/unbuilt-requirements.md`
— **отсутствует в используемом репозитории**: папки
`2026-11-12-managed-agent-execution` нет в `openspec/changes/archive/`, и файла
`unbuilt-requirements.md` нет нигде в архиве (проверено `find`).

Документ **существует в публичном GitHub**:
https://github.com/anatse/eap/blob/da37b711/openspec/changes/archive/2026-11-12-managed-agent-execution/unbuilt-requirements.md
(проверён чтением, коммит `da37b711`). Его текст:

> REQ-MAE-002: в коде есть только общий флаг controller `DispatchMode`
> (`crates/agent-controller/src/lib.rs`), выбора на уровне System или репозитория
> с приоритетом узкой настройки нет. REQ-MAE-009: метрики и event-driven цикл
> есть, но не найдены backoff с jitter, явные rate limits, постраничная
> reconciliation и тест «покой не сканирует всё»; требование принято не
> полностью, поэтому не принято вовсе. Источник: проверка задачи 2.1,
> `inventory.md`. Текст ниже — из дельты change'а, в `openspec/specs/` не слит.
> Вернуть можно новым change'ом, когда поведение будет построено и доказано.

Причина отсутствия локально: документ является частью дельты change'a
`managed-agent-execution`, которая в локальном репозитории находится в активном
(не заархивированном) состоянии, и его `unbuilt-requirements.md` не был
перенесён в `openspec/changes/archive/` ani в `openspec/specs/`. Требования не
слиты в normative specs.

### 4.2 Актуальное состояние механизмов по коду и specs

**REQ-MAE-002 (режим диспетчеризации для области System/репозитория):**
- В коде есть enum `DispatchMode` (`crates/agent-controller/src/lib.rs:1339`) со
  значениями `External`, `Managed`, `Mixed`, и поле `mode` на уровне
  контроллера (`:1353`). Принятие решения `DispatchDecision` —
  `ExternalWorker` / `ManagedWorker` / `ExternalOrManaged` (`:1443-1445`).
- **Нет** выбора на уровне System или репозитория с приоритетом узкой настройки;
  **нет** требования, что в mixed только один исполнитель получает владение через
  общий атомарный claim (разрыв со сценарием требования).
- Статус требования: **NOT IMPLEMENTED как целое** (флаг есть, полное поведение
  — нет). Не считать ранее не принятое требование действующим нормативным без
  соответствующего OpenSpec.

**REQ-MAE-009 (ограниченная фоновая работа):**
- Метрики и event-driven цикл есть (`operational-resource-efficiency` REQ-OPS-001…011,
  `scheduled-task-start`, `stale-created-runs`).
- **Не найдены**: backoff с jitter, явные rate limits, постраничная
  reconciliation, тест «покой не сканирует всё».
- Статус требования: **NOT IMPLEMENTED как целое** (частичные механизмы есть,
  полное поведение — нет).

Влияние на измеряемую эффективность: отсутствие весового учёта стоимости фоновых
обходов искажает измерение idle-разрешения (сценарий A). Возврат требований
отдельным change — только после измерений; пока NOT APPLICABLE для P0.1.

---

## 5. Источники наблюдения (приоритет по §7.1) и Measurement Inventory

### 5.1 Порядок приоритета источников
1. Существующая телеметрия EAP.
2. Agent Run journals и events.
3. Model Gateway usage и admission data.
4. Kubernetes, kubelet, container runtime metrics.
5. Метрики ОС и cgroups.
6. PostgreSQL и blob storage.
7. Внешние временные benchmark scripts (только при недостатке существующих).
8. Минимальные изменения instrumentation в production-коде (последний приоритет;
   не реализуется в P0.1R — только определяется).

OpenTelemetry / distributed tracing — возможное средство, не обязательная новая
инфраструктура. Корреляция через существующие идентификаторы (System, Development
Context, Change, Task, Agent Run, Attempt, Workspace, Kubernetes Job/Pod,
Model Call, Tool Call, Checkpoint, Validation Job, Evidence). Без параллельной
модели идентичности; без уникальных run/task ID как неограниченных labels
Prometheus; без секретов в telemetry (REQ-ARJ-003 маскирование).

### 5.2 Measurement Availability Register (фактическая проверка стенда)

Проведена минимальная read-only диагностика существующего рабочего стенда через
MCP (исторические Agent Runs, журнал, чекпоинты). Не запускались новые
production agent runs. Конфигурация стенда не менялась.

| Метрика | Источник | Способ получения | Фактический результат проверки | Ед. изм. | Корреляция | Ограничения |
|---|---|---|---|---|---|---|
| Полное время до принятого результата (wall-clock) | `get_agent_run` / `list_agent_runs` | `started_at` → `finished_at` | **CONFIRMED** — поля presence и значения подтверждены на исторических run'ах | с | run_id, task_id, repo_id | заполняется только в терминальный статус |
| Стоимость принятого результата (включая неудачи) | `get_agent_run` | `input_tokens`, `output_tokens`, `reported_cost_micros`, `usage_source` | **CONFIRMED (частично)** — поля существуют; заполняются self-отчётом хаверса при переходе в терминальный статус | микроединицы / токены | run_id | self-отчёт, не вычисление платформы; null до завершения |
| Task queue latency | `get_agent_run` | `created_at` → `started_at` | **CONFIRMED** — оба поля presenti на исторических run'ах | с | run_id, task_id | — |
| Dispatch latency | `get_agent_run` | `created_at` → `started_at` | **CONFIRMED** | с | run_id, task_id | — |
| Claim latency | `agent_tasks` claim (код `agent_tasks.rs:602-626`) | атомарный CAS claim, событие статуса задачи | **SOURCE_EXISTS** — механизм в коде подтверждён; чтение через stand не демонстрировалось | с | task_id | нет подтверждённого read API для истории claim |
| Job / Pod startup duration | Kubernetes kubelet / container runtime | не запрашивалось через MCP | **BLOCKED** — нет доступа к стенду K8s через MCP | с | job_id, pod_id | требует production instrumentation или stand access |
| Image pull duration | Container runtime (CRI) | не запрашивалось | **BLOCKED** — нет stand access | с | job_id, image_digest | требует stand access |
| Image unpack duration | Container runtime | не запрашивалось | **BLOCKED** — нет stand access | с | job_id | требует stand access |
| Checkout duration | Worker loop события (`worker.rs`) | не запрашивалось | **GAP** — механизм в коде, read API не подтверждено | с | job_id, run_id | источник не подтверждён на стенде |
| CFS throttling (`nr_periods`, `nr_throttled`) | cgroups / K8s metrics | не запрашивалось | **BLOCKED** — нет stand access | счётчики / с | job_id, node | требует stand access |
| Model TTFT | Model Gateway ledger | нет прямого MCP-инструмента подтверждено | **GAP** — MGW usage ledger существует в коде (`model-core`), но чтение через MCP не подтверждено | с | run_id, deployment_id | требует instrumentation или прямого запроса к MGW |
| Model generation duration | Model Gateway ledger | 同上 | **GAP** — см. TTFT | с | run_id | требует instrumentation |
| Input / output tokens | `get_agent_run` | `input_tokens` / `output_tokens` | **CONFIRMED (частично)** — поля existen; заполняются при завершении run | токены | run_id | self-отчёт; null до терминального статуса |
| Cached / uncached tokens (prompt cache) | Отчёт провайдера | не подтверждено | **GAP** — провайдер не всегда выдаёт; не вычислять платформе | токены | run_id | ACCEPT gap — не критично для основных вопросов |
| Tool duration | `get_agent_run_journal` (REQ-ARJ-002) | записи раундов с аргументами/результатом/длительностью | **SOURCE_EXISTS** — API и структура журнала подтверждены; записи пусты для running run (неterminal) | с | run_id, tool_call_id |.entries требуют завершённого run'а с journal_enabled=true |
| Retry overhead | run journal + Model Gateway ledger | комбинирование записей | **PARTIAL** — источник существует, но не демонстрировалось на завершённом run'е | с / счётчик | run_id, attempt_id | требует завершённого run'а |
| Build / test duration | Jenkins / локальный executor (`.platform/tasks.yaml`) | не запрашивалось | **GAP** — источник не подтверждён через MCP | с | task_id, run_id | требует доступа к Jenkins/stand |
| Checkpoint publish / restore latency | `list_checkpoints` / `get_checkpoint` + `agent_checkpoints.rs` | чтение чекпоинтов run'а | **CONFIRMED (source)** — API работает (возвращает чекпоинты run'а); пусто для running run (ещё не созданы) | с | run_id, checkpoint_id | артефакты создаются в ходе run'а |
| Checkpoint logical / uploaded / downloaded bytes | `list_checkpoints` + артефакты (MAX_CHECKPOINT_BYTES 64 MiB) | чтение чекпоинтов | **CONFIRMED (source)** — лимиты и структура в коде; фактические байты на завершённых run'ах не проверялись | байт | checkpoint_id | requires completed checkpoint |
| Факт. и зарезервированные ресурсы (CPU, память, memory-time) | cgroups / K8s | не запрашивалось | **BLOCKED** — нет stand access | секунды / байт | job_id, node | требует stand access / production instrumentation |

Вывод: обязательные метрики времени выполнения, токенов, стоимости, очереди,
диспатча и чекпоинтов имеют подтверждённые источники. Метрики инфраструктуры
(K8s, cgroups, checkout, image pull, CFS throttling, реальные ресурсы) —
BLOCKED/GAP без stand access; инициальный baseline возможен без них, но
ресурсная метрика останется частичной (INCONCLUSIVE по ресурсам без
production instrumentation, которое пока не разрешено владельцем).

### 5.3 Классификация метрик
Обязательные: полное время, стоимость, время очереди, диспатч, токены
(in/out), чекпоинты (latency + байты), success rate.
Диагностические: claim, image pull/unpack, checkout, CFS throttling, TTFT,
generation, cached tokens, retry overhead, build/test, реальные ресурсы,
idle-след сервера.
Дополнительные: provider queue time, tool schema размер, system instructions.

---

## 6. Instrumentation Gap Register (уточнённый, раздел 6.5)

Для каждого gap: обязательный исследовательский вопрос, который невозможно
разрешить; почему существующих источников недостаточно; возможен ли начальный
baseline без метрики; достаточно ли внешнего component benchmark; требуется ли
production instrumentation. Класс: A (до baseline), B (только при подтверждении
узкого места), C (необязательная диагностика).

| Gap | Метрика | Вопрос, который нельзя разрешить | Почему источников недостаточно | Baseline без метрики | Component benchmark достаточно? | Production instrumentation? | Класс | Решение |
|---|---|---|---|---|---|---|---|---|
| G1 | Весовой счётчик затрат startup-обходов | Сколько стоит фоновая индексация при рестарте (сценарий A)? | Один семафор без весовой диагностики (REQ-OPS-007); счётчик по индексатору скрывает стоимость | Да — REQ-OPS-002 idle-бюджет сервера доступен и покрывает server-уровень idle | Нет (нужен реальный стенд) | Требуется (изменение сервера) | B | FIX — реализовывать в P0.2 только если idle/backfill узкое место подтверждено |
| G2 | Размер checkout / перенесённые байт Git | Точная стоимость checkout (B, D)? | Нет подтверждённого read API для размера checkout на стенде | Да — длительность checkout отвечает на основной вопрос; байты не критичны (по замечанию владельца) | Нет | Требуется (worker) | C | ACCEPT — байты не критичны, длительность через worker события |
| G3 | Provider queue time | Доля ожидания провайдера в модели? | Провайдер не всегда выдаёт; не всегда различимо | Да | Нет | Нет (провайдер-специфично) | C | ACCEPT |
| G4 | Фактические загруженные байты образа | Реальный размер image pull (I, M)? | Нет stand access к container runtime | Да — длительность pull отвечает на вопрос cold start; байты не критичны | Нет | Требуется (K8s/runtime) | C | ACCEPT |
| G5 | Model TTFT / generation duration | Доля модели в критическом пути? | MGW ledger не читается напрямую через MCP (инструмент не подтверждён) | Да для 초기 baseline (токены/стоимость через run запись) | Нет — нужен реальный провайдер | Требуется (MGW чтение) | B | FIX — в P0.2 если модель подтвердится узким местом |
| G6 | Факт. и резерв. ресурсы (CPU, память, memory-time) | Потребление ресурсов на задачу (главная метрика #3)? | Нет stand access к K8s/cgroups через MCP | Частично — ресурсная метрика будет INCONCLUSIVE без stand access | Нет | Требуется (stand/production) | A | BLOCKED — неразрешимо в P0.1R (production instrumentation не разрешено) |

Решение по критическому gap G6: baseline возможен без точных ресурсов, но
ресурсная основная метрика маркируется INCONCLUSIVE. Это не блокирует Gate, если
владелец принимает частичный baseline по ресурсам.

Общее решение: **начальный baseline без production changes** возможен на базе
подтверждённых источников (Agent Run, журнал, чекпоинты, токены/стоимость).
Production instrumentation (I1–I4) не реализовывать в P0.1R.

---

## 7. Pre-registered исследовательский протокол (раздел 6.7)

Исследовательские вопросы (фиксируются в P0.1; ответы — в P0.3):

Q1. Какова доля cold start в полном времени для классов D1–D3?
Q2. Какова доля модели, инструментов, инфраструктуры (checkout, pull, context)
    в критическом пути?
Q3. Есть ли существенная параллельность независимых read-only tool calls (J)?
Q4. Какова стоимость ожиданий (checkpoint/restore vs удержание среды) (F)?
Q5. Каков idle-след сервера и фоновая стоимость рестарта (A)?

Проверяемые гипотезы (предварительные, будут подтверждаться или опровергаться
данными, не принимаются за истину):

H1. Cold start является существенной долей wall-clock для коротких задач (B).
H2. История инструментов пересылается целиком каждый раунд (подтверждено
    замерами harness-token-economy: 86–89% символов — tool-результаты).
H3. Фоновые startup-обходы сериализованы одним семафором без весовой диагностики
    (подтверждено REQ-OPS-007).

Первичные метрики: полное время до принятого результата, стоимость принятого
результата, факт./резерв. потребление ресурсов (частично).

Диагностические метрики: как в разделе 5.3 (диагностические).

Ожидаемые источники дисперсии: недетерминизм модели, нагрузка провайдера/сети,
состояние кэшей (image, Git, зависимостей, build), нагрузка нод, parity
холодного/прогретого состояния.

Практические пороги улучшения (раздел 16 задания, приняты владельцем):
сокращение полного времени целевого класса ≥ 10%; либо снижение стоимости ≥ 10%;
либо сокращение ресурсов ≥ 15%. Исключения для простых недорогих изменений.
Не считаются доказательством статистической значимости.

Правила включения/исключения наблюдений: выбросы не удаляются без заранее
предусмотренного правила; неудачные прогоны, retries, cancellations фиксируются.
Не увеличивать выборку до достижения p-value.

Правила расчёта выборки: пилот 3 прогона на класс D1–D3, 5 парных сравнений
cold/warm; основная выборка в рамках утверждённого бюджета.

Правила интерпретации: медиана, min/max, разброс, доверительные интервалы;
p95/p99 не объявлять достоверными при недостаточном числе наблюдений.

Предельный бюджет P0.1: один рабочий день, не более 8 инж. часов, без платных
benchmark-серий, без изменения production runtime (раздел 6.8 задания).
P0.1R: один сеанс ≤ 4 инж. часа.

Условия остановки: превышение бюджета, вывод владельца, или исчерпание P0.1
exit criteria. При остановке сохранить raw measurements, промежуточные выводы,
ограничения, оставшиеся вопросы, обоснование дополнительного бюджета.

Новые гипотезы после начала baseline — exploratory findings. Не выдавать
post-hoc наблюдения за подтверждение заранее сформулированных гипотез.

---

## 8. Benchmark fixtures (классы Coding D1–D3 и остальные сценарии)

Фикстуры зафиксированы ниже (выбор делегирован инженеру, владельцу дополнительного утверждения
каждого репозитория не требуется при соблюдении утверждённых ограничений). Используются
изолированные локальные клоны репозитория `enterprise-git-platform` на коммите
`7610c7238` (мастер, базовый аудит). Production-репозитории владельца не изменяются.
Точный pinning коммитов зафиксирован здесь же; переpinning до платного пилота не откладывается.

Модель деплоя: каталог моделей организации пуст (`list_model_catalog` не вернул сущностей),
регистрируемых деплоев нет, тарифы неизвестны. В фикстурах указано `не зарегистрировано`;
исторические model_id (`deepseek-flash`, `gpt-6.2-sol`, `nemotron-3.5-super-vl-free` и др.)
приводятся лишь как справочные. Для платного пилота деньги бюджета считаются по формуле
с неизвестным параметром тарифа (см. §12).

### D1 — Малый репозиторий (Coding, без обязательной компиляции, независимые проверки)
- Repository: `enterprise-git-platform`, изолированный локальный клон, commit `7610c7238`.
- Постановка: добавить read-only проверку согласованности OpenSpec — скрипт,
  убеждающийся, что каждый `openspec/changes/*/.openspec.yaml` содержит
  `schema: spec-driven`, и завершающийся нулём при соответствии, ненулевым — при нарушении.
- Объём изменения: один новый скрипт + собственная приёмочная проверка; компиляция не требуется.
- Исполнительный профиль: локальный shell/инструмент, без вызова модели (model deployment: N/A).
- Build/test команды: компиляции нет; приёмка — запуск скрипта (ожидается exit 0) и
  умышленная порча одного `.openspec.yaml` (ожидается exit 1).
- Acceptance criteria: скрипт существует; exit 0 на текущем дереве; exit 1 при порче;
  независимая проверка — shell-скрипт, не модель.
- Reset procedure: `git checkout -- .` и удаление временного файла порчи.
- Ресурсные ограничения: минимальные (один короткий запуск, нет модели).

### D2 — Средний репозиторий (изолированная копия EAP, компиляция затрагиваемых компонентов)
- Repository: `enterprise-git-platform`, изолированный локальный клон, commit `7610c7238`.
- Постановка (конкретное инженерное изменение): исправить извлечение зависимости из
  реальной строки `tasks.md` change `propose-onto-existing-branch` — тест
  `crates/spec/tests/task_line.rs::every_real_line_with_a_dependency_clause_yields_dependencies`
  **падает на исходном коде** (подтверждено на чистом `7610c7238`). Требуемый результат:
  зависимость `0.1 (D1)` извлекается из реальной строки, тест зелёный.
- Объём изменения: `crates/spec` (парсер строки задачи), один файл.
- Исполнительный профиль: coding; model deployment: не зарегистрировано.
- Build/test команды: `cargo check --locked -p spec`; `cargo test --locked -p spec --test task_line`.
- Acceptance criteria (независимая проверка, отличающая исходное от требуемого):
  `cargo test -p spec --test task_line` зелёный (исходно — 1 failed). **Обнаружение
  отсутствия изменения доказано:** тест красный до правки, зелёный после; мутация
  «не извлекать зависимость» возвращает красный.
- Reset procedure: `git checkout -- .`.
- Ресурсные ограничения: средние (один крат, без полной сборки workspace). Известный
  pre-existing красный тест `task_line` (см. evidence/component-baseline-2026-12-05.md)
  не засчитывается как дефект аудита; он — мишень D2.

### D3 — Крупный репозиторий (полноценный build/test, несколько инж. стадий)
- Repository: `enterprise-git-platform`, изолированный локальный клон, commit `7610c7238`.
- Постановка (конкретное многостадийное изменение): добавить в `crates/spec` проверку
  согласованности `scope.yaml` change'а с репозиториями задачи и подключить её в
  `apps/xtask` (новая подкоманда или шаг lint). Стадии: (1) реализация проверки +
  unit-тест, (2) подключение в xtask + smoke-команда, (3) прогон на реальном дереве.
- Объём изменения: `crates/spec` + `apps/xtask`, несколько стадий.
- Исполнительный профиль: coding; model deployment: не зарегистрировано.
- Build/test команды: `cargo check --locked -p spec -p xtask`;
  `cargo test --locked -p spec --lib`; `cargo clippy --locked -p spec -p xtask -D warnings`;
  smoke-команда xtask на реальном дереве.
- Acceptance criteria (независимая проверка): новый unit-тест проверки красный до
  реализации и зелёный после; smoke-команда xtask выявляет намеренно испорченный
  `scope.yaml` (exit ≠ 0) и проходит на корректном (exit 0). **Обнаружение отсутствия
  доказано:** unit-тест и smoke-команда красные без реализации.
- Reset procedure: `git checkout -- .`.
- Ресурсные ограничения: высокие (сборка двух кратов, несколько стадий).

D1 не подменяется сценариями Explore/Proposal. Остальные сценарии первой волны
(Idle resource efficiency, Short Explore, OpenSpec Proposal, Cold/warm startup,
Checkpoint/resume, независимые tool operations) используют те же изолированные клоны
или имеющиеся исторические Agent Runs; отдельных новых production-репозиториев не создаётся.

## 8a. Независимые приёмочные проверки (acceptance checks)

Для каждого фикстуры приёмка независима от исполняющего агента:
- D1: shell-скрипт проверки schema; ожидаемые exit-коды 0/1.
- D2: `cargo check`/`cargo test` на крате `spec`; зелёный прогон.
- D3: сборка + тесты spec/metadata + clippy `-D warnings`; зелёный прогон.
Проверки автоматизированы и фиксируются в репозитории change'а (scripts/bench).
LLM-review допускается только как дополнительная диагностика, не заменяет приёмку.


---

## 9. Метрики, статистика, недетерминизм, приёмка

### 9.1 Первичные и диагностические метрики
Первичные: см. раздел 5 (Measurement Inventory, обязательные).
Диагностические: см. раздел 5.3. Каждая первичная метрика связана с
исследовательским вопросом и последующим решением (раздел 6.4 задания).

### 9.2 Статистический анализ
- α = 0.05, мощность ≥ 80% как предварительные ориентиры (раздел 8.3 задания).
- Минимальный практически значимый эффект, уровень значимости, статистическая
  мощность, способ расчёта размера выборки, доверительные интервалы, правила
  учёта múltiвных сравнений — определяются в P0.2 на основании пилота.
- Отражать: число наблюдений, медиану, min/max, разброс, доверительные
  интервалы, причины исключения, ошибки и выбросы.
- Не объявлять фиксированное число прогонов статистически достаточным без
  обоснования.

### 9.3 Политика недетерминизма модели
Для каждого end-to-end сценария фиксировать: модель deployment, доступную версию
модели, temperature, seed (если поддерживается), sampling parameters, prompt
hash, tool schema hash, context window, agent profile, skillsets, budgets, retry
policy (раздел 8.4 задания). Не считать одинаковый seed гарантией полной
детерминированности. Использовать recorded/replayed workload для отделения
harness-эффекта от model-эффекта. При сравнении реальных agent runs не требовать
одинаковой последовательности tool calls; сравнивать достижение одинаковой
инж. цели, качество, затраты, время, число попыток.

### 9.4 Independent acceptance criteria (раздел 11 задания)
Принятый benchmark result должен: выполнить заданные требования; пройти
обязательные автоматизированные проверки; содержать необходимые evidence;
соблюдать scope и policy; не ослаблять существующие тесты; не содержать
известных блокирующих дефектов. Агент не может принимать свой результат;
автоматизированные проверки — независимы от исполняющего агента; требования,
непроверяемые автоматически — независимому человеку-ревьюеру. LLM-review —
дополнительный диагностический источник, не заменяет обязательную приёмку.

### 9.5 Quality Regression Guard (раздел 12 задания)
Для каждого будущего optimization change: обязательные инварианты security,
fencing, recovery, evidence, acceptance (нарушения недопустимы); минимально
допустимый success rate; границы ухудшения вероятностных показателей
(предлагаемая граница acceptance pass rate — не более 1 п.п., если
статистически и экономическиосуществимо); способ независимого подтверждения
качества; размеры выборки; критерии остановки и отката. Не считать отсутствие
статистически значимой разницы доказательством отсутствия регрессии. Данные
недостаточны — INCONCLUSIVE.

---

## 6a. Конкретный запрос на недостающий read-only доступ к стенду (владельцу)

G6 (реальные и зарезервированные ресурсы: CPU, память, memory-time, CFS throttling,
image pull/unpack, checkout duration) — основной инфраструктурный блокер.
До получения доступа сценарии инфраструктурных измерений остаются BLOCKED;
начальный baseline возможен без них, но ресурсная метрика #3 — INCONCLUSIVE.

Запрос владельцу (read-only, без cluster-admin, без секретов, без write-прав):

- Какие данные необходимы: Kubernetes events; Pod lifecycle; CPU/memory metrics;
  requests/limits; CFS throttling (nr_periods, nr_throttled); controller/worker
  логи; image pull/unpack telemetry (фактические загруженные байты образа);
  доступные storage/network metrics.
- Почему существующих источников недостаточно: через MCP доступны только
  Agent Run / журнал / чекпоинты; K8s, cgroups, container runtime, checkout и
  реальное потребление ресурсов через MCP не подтверждены (BLOCKED/GAP).
- Затрагиваемый namespace/компонент: namespace managed-агентов (Job/Pod
  `managed-agent-worker`), компоненты agent-controller и agent-worker, containerd/CRI.
- Какие минимальные read-only разрешения нужны: просмотр Pod/Job событий и
  логов, метрики kubelet/cAdvisor (CPU, память, throttling), метрики
  container runtime (image pull/unpack duration, загруженные байты). Не требуется
  cluster-admin, не требуются секреты, не требуются write-права.
- Какие команды/эндпоинты будут использоваться: `kubectl get pods/events/logs`
  (read-only), kubelet/cAdvisor metrics endpoint, CRI imagefs/pull метрики,
  при наличии — Prometheus/Metrics сервер стенда.
- Какие сценарии останутся BLOCKED без доступа: сценарий I (Cold/Warm Startup)
  частично (image pull/unpack), сценарий M (Concurrent Image Startup), измерение
  реальных ресурсов и зарезервированных ресурсов (основная метрика #3), checkout
  duration (G2 точные байты — уже ACCEPT, длительность через события worker'а).

При получении доступа эти сценарии переводятся из BLOCKED в измеримые; пока —
baseline на существующей телеметрии (Agent Run, журнал, чекпоинты, токены/стоимость
проспективно).

---


Состояния: ABSENT / PRESENT_PACKED / PRESENT_UNPACKED / PRESENT_IN_USE.
Для начального исследования использовать ABSENT и PRESENT_UNPACKED.
Вариации: один агент / N агентов; одинаковый / различный image digest;
одна / разные ноды; холодное / прогретое состояние. Минимальная матрица,
достаточная для различения гипотез; не требовать полного декартова произведения.

---

## 11. Процедура проверки instrumentation overhead (раздел 7.3 задания)

Допустимые накладные расходы: не более 2% роста CPU-seconds при одинаковой
нагрузке; не более 5% роста wall-clock latency сценария D2; absence необоснованного
роста памяти, I/O, объёма журналов. Проверить instrumentation-on/off на
сопоставимых workload. Предложить ограничение telemetry volume, sampling,
retention. Реализация — в P0.2; P0.1R только определяет процедуру и пороги.

---

## 12. Бюджет P0.2–P0.3 (три варианта)

Предельный бюджет P0.1 (один рабочий день, 8 инж. часов, без платных серий)
**не является** бюджетом P0.2–P0.3. Точные тарифы моделей и денежные цены не
известны; где тариф недоступен — дана формула расчёта и недостающий параметр.
Не придумывать фактические цены.

### Вариант 1 — Economy (минимальный, достаточный для обнаружения существенных проблем)
| Ресурс | План | Максимальный предел |
|---|---|---|
| Денежные расходы | не определено (тариф unknown) | формула: model_calls × tariff_per_call; параметр tariff_per_call неизвестен |
| Input tokens | 3 000 | 6 000 |
| Output tokens | 2 000 | 4 000 |
| Model calls | 60 | 120 |
| End-to-end runs | 9 (пилот 3×D1–D3) | 15 |
| Component runs | 6 (image pull, checkout, checkpoint) | 12 |
| Replay runs | 0 | 5 |
| CPU-hours | 2 | 4 |
| Memory-time | 4 GiB·ч | 8 GiB·ч |
| Время стенда | 0,5 рабочего дня | 1 рабочий день |
| Инженерное время | 4 ч | 8 ч |
| Календарный срок | 2 рабочих дня | 5 рабочих дней |

Исследовательские вопросы без ответа: Q1 (cold start — требует image pull, нет stand access), Q5 (idle-следов сервера без весового счётчика обходов), точная ресурсная метрика #3 (G6 BLOCKED).

### Вариант 2 — Balanced (рекомендуемый)
| Ресурс | План | Максимальный предел |
|---|---|---|
| Денежные расходы | не определено (тариф unknown) | формула: model_calls × tariff_per_call + replay_runs × tariff_replay; tariff_per_call неизвестен |
| Input tokens | 10 000 | 20 000 |
| Output tokens | 6 000 | 12 000 |
| Model calls | 200 | 400 |
| End-to-end runs | 24 (пилот + основная выборка D1–D3) | 40 |
| Component runs | 18 | 30 |
| Replay runs | 10 | 20 |
| CPU-hours | 6 | 12 |
| Memory-time | 12 GiB·ч | 24 GiB·ч |
| Время стенда | 1 рабочий день | 3 рабочих дня |
| Инженерное время | 8 ч | 16 ч |
| Календарный срок | 5 рабочих дней | 10 рабочих дней |

Исследовательские вопросы без ответа: Q1 частично (без stand access к K8s), точный idle-след фоновых обходов (G1, требует production instrumentation).

### Вариант 3 — Extended
| Ресурс | План | Максимальный предел |
|---|---|---|
| Денежные расходы | не определено (тариф unknown) | формула: model_calls × tariff_per_call + replay_runs × tariff_replay + component_runs × tariff_component |
| Input tokens | 25 000 | 50 000 |
| Output tokens | 15 000 | 30 000 |
| Model calls | 500 | 1 000 |
| End-to-end runs | 60 | 100 |
| Component runs | 40 | 80 |
| Replay runs | 30 | 60 |
| CPU-hours | 15 | 30 |
| Memory-time | 30 GiB·ч | 60 GiB·ч |
| Время стенда | 3 рабочих дня | 7 рабочих дней |
| Инженерное время | 16 ч | 32 ч |
| Календарный срок | 10 рабочих дней | 20 рабочих дней |

Исследовательские вопросы без ответа: все ответены в principe, но ресурсная метрика #3 (G6) остаётся INCONCLUSIVE без stand access.

**Рекомендация:** вариант **Balanced** — минимальный по затратам, достаточный для
подтверждения или опровержения существенных проблем (Q1–Q5) и для baseline по
основным метрикам времени, стоимости и токенов.

Все три варианта: достижение любого утверждённого предела = запрет новых
экспериментов; не увеличивать бюджет автоматически; не превышать ради
статистически значимого результата.

---

## 13. Sampling Plan (до базового измерения)

Зафиксировано до baseline (разрешается уточнение окончательного размера выборки
после pilot в рамках заранее утверждённого максимума; не переносить определение
максимальных размеров на P0.2):

- Проверяемые гипотезы: H1–H3 (раздел 7).
- Первичные метрики: полное время, стоимость, ресурсы (раздел 5.3).
- Критерии интерпретации: медиана, min/max, разброс, доверительные интервалы;
  p95/p99 не достоверны при недостаточном числе наблюдений.
- Правила включения/исключения: выбросы не удаляются без правила; неудачные
  прогоны/retries/cancellations фиксируются.
- Pilot plan: 3 прогона на класс D1–D3; 5 парных сравнений cold/warm (не десять
  платных end-to-end runs; модели только там, где участие необходимо).
- Первоначальный размер выборки: 9 e2e (D1–D3) + 5 пар cold/warm.
- Максимальный размер выборки: по варианту Budget (Economy 15, Balanced 40,
  Extended 100 e2e runs).
- Правила расширения: в рамках максимума варианта, по заранее утверждённым
  правилам; не до p-value.
- Условия остановки: превышение бюджета, вывод владельца, или исчерпание
  exit criteria.
- Требования к точности: α = 0.05, мощность ≥ 80% (ориентиры).
- Acceptance methodology: независимая приёмка, агент не принимает свой результат,
  автоматизированные проверки независимы (раздел 9.4).

Разделение экспериментов: component (image pull, checkout, checkpoint — без модели),
replay (записанная последовательность операций), end-to-end (реальный агент + модель
с независимой приёмкой). Результаты режимов не смешивать; происхождение каждого
измерения помечать явно.

---

## 14. Необходимые изменения instrumentation (шаг 7, не реализовывать)

| # | Изменение | Проблема | Компоненты | Минимальный scope | Риск | Класс | Конфликт |
|---|---|---|---|---|---|---|---|
| I1 | Весовой счётчик затрат startup-обходов | Точность idle-след (A) | сервер, индексаторы | эндпоинт/раздел диагностики | низкий | B | System Development Context (индексаторы) |
| I2 | Поля размера checkout / байт Git | Точность затрат Checkout (B, D) | worker loop | поля в событиях loop | низкий | C | Worker Lifecycle — согласование §4.4 |
| I3 | Фактические загруженные байты образа | Точность cold start (I, M) | kubelet/container runtime | чтение логов runtime | низкий | C | нет |
| I4 | Минимальная production instrumentation (G1, G2, G4, G5, G6) | Закрытие критических gaps | критические компоненты | самый узкий объём, только обязательные метрики | средний | A (G6), B (G1, G5) | System Development Context (карта §16) |

Производственные изменения, затрагивающие конфликтующие модули, ждут интеграции
System Development Context или решения Project Owner (раздел 19, §7.2 задания).
Дополнительные production instrumentation changes пока не разрешены владельцем.

---

## 15. Карта конфликтов с System Development Context (раздел 19 задания)

В EAP параллельно выполняется change System Development Context (приоритет при
конфликте). Карта пересечений:

| Модуль / контракт | Пересечение | Порядок |
|---|---|---|
| Agent Controller | очередь задач, claim, Job lifecycle | исследовательские артефакты параллельно; production instrumentation ждёт интеграции SDC |
| Worker | agent loop, checkpoint, модель | не менять lifecycle без согласования (§4.4) |
| Agent Context | Context Pack, контекст | не дублировать идентичность линии разработки |
| Workspace | независимые writable workspaces | не использовать общий writable checkout между агентами (§O2) |
| MCP contracts | вызовы MCP, шлюз | не менять транспорт MCP без необходимости (§O4) |
| Change Identity | идентификаторы run/task | переиспользовать существующие ID, не создавать параллельную модель |
| Snapshot / Checkpoint | чекпоинты, восстановление | не менять recovery contract без согласования (§4.4) |
| Agent Run | run, grant, статус | корреляция через существующие ID |
| Evidence | evidence, журналы | не попадание секретов в telemetry |
| SQL migrations | схема БД | не изменять схему БД без разрешения владельца (§4.9) |
| REST API | эндпоинты run, задач, чекпоинтов | не ломать контракты |
| frontend | страница запуска, модели | исследовательские UI могут быть параллельны |
| lifecycle contracts | ожидание, освобождение среды | не менять lifecycle без отдельного согласования (§4.4) |

После интеграции System Development Context: обновить environment manifest,
проверить совместимость, определить затронутые сценарии, выполнить контрольные
измерения.

---

## 16. Решения владельца (уже принятые и требующие утверждения)

**Уже принято владельцем (P0.1R):**
- Измеряемые показатели: сокращение времени ≥10%; либо снижение стоимости ≥10%;
  либо снижение ресурсов ≥15% (не доказательство статистической значимости).
- Quality Regression Guard: обязательные инварианты не ослабляются; граница
  вероятностной регрессии acceptance pass rate — не более 1 п.п.;
  non-inferiority методология; недостаток выборки — INCONCLUSIVE.
- System Development Context имеет приоритет при конфликте изменений.
- Дополнительные production instrumentation changes не разрешены пока.
- Local Runtime остаётся вне scope.
- P0.2, P0.3, P0.4 — HOLD. Оптимизации O1–O7, Local Runtime, Warm Pool,
  изменение production runtime — не разрешены.

**Требуют утверждения Project Owner:**
1. Бюджет P0.2–P0.3 (один из трёх вариантов Economy / Balanced / Extended) с
   жёстким stop-loss.
2. Программа измерений (сценарии, фикстуры, выборки).
3. Разрешение на production instrumentation (I1–I4), если затрагивают модули
   System Development Context.
4. Подтверждение практических порогов и границы QRG.
5. Решение о возврате REQ-MAE-002 / REQ-MAE-009 отдельным change (пока
   NOT APPLICABLE для P0.1).

---

## 17. P0.1 Exit Checklist (раздел 6.9, полный список §6.9)

Статус: PASS — проверяемая ссылка на evidence; FAIL — конкретный вопрос;
BLOCKED — конкретный вопрос; N/A — причина. «В работе» не является прохождением Gate.

| # | Критерий | Статус | Evidence / вопрос |
|---|---|---|---|
| 1 | Определены исследовательские вопросы и проверяемые гипотезы | PASS | design.md §7 (Q1–Q5, H1–H3) |
| 2 | Подготовлена карта фактической архитектуры исполнения | PASS | design.md §2 (таблица переходов) |
| 3 | Проведена инвентаризация существующих оптимизаций | PASS | design.md §3 (таблица 15 пунктов) |
| 4 | Проверено состояние REQ-MAE-002 и REQ-MAE-009 | PASS | design.md §4 (код lib.rs:1339,公共 doc da37b711) |
| 5 | Для каждой обязательной метрики известен источник либо зарегистрирован gap | PASS | design.md §5.2 (таблица availability) |
| 6 | Для каждого gap определено влияние на выводы | PASS | design.md §6 (таблица gaps) |
| 7 | Для каждого gap принято решение FIX / ACCEPT / DROP SCENARIO | PASS | design.md §6 (решения в колонке «Решение») |
| 8 | Определены benchmark fixtures | PASS | design.md §8 (D1–D3 зафиксированы на commit `7610c7238`, изолированные клоны) |
| 9 | Определены классы Coding-задач D1–D3 | PASS | design.md §8 |
| 10 | Определены первичные и диагностические метрики | PASS | design.md §5.3 |
| 11 | Определены правила статистического анализа | PASS | design.md §9.2 |
| 12 | Определена политика недетерминизма модели | PASS | design.md §9.3 |
| 13 | Определены независимые acceptance criteria | PASS | design.md §9.4 |
| 14 | Определён Quality Regression Guard | PASS | design.md §9.5 |
| 15 | Подготовлена cache state matrix | PASS | design.md §10 |
| 16 | Определена процедура проверки instrumentation overhead | PASS | design.md §11 |
| 17 | Подготовлен бюджет с жёсткими потолками | PARTIAL | P0.1 бюджет — design.md §13; Economy pilot upper bound зафиксирован
  (design.md §12, tasks.md §15); полный бюджет P0.2–P0.3 (три варианта) требует
  утверждения владельца |
| 18 | Определены stop-loss и правила остановки | PASS | design.md §7, §12 |
| 19 | Подготовлена карта конфликтов с System Development Context | PASS | design.md §15 |
| 20 | Зафиксирован предварительный исследовательский протокол | PASS | design.md §7 |

Вывод по Gate: обязательные критерии 1–7, 9–16, 18–20 — PASS. Критерии 8 (фикстуры) и 17 (бюджет P0.2–P0.3) требуют решений владельца → **Measurement Readiness Gate не пройден vollständig; P0.1 принят частично.** Переход к P0.2 после утверждения владельцем бюджета, программы и фикстур.

---

## 18. P0.1R Budget (не более 4 инженерных часов, без платных серий)

P0.1R — один дополнительный ограниченный исследовательский сеанс. Работа по
этому заданию ведётся в рамках этого лимита. При исчерпании — частичный результат
и конкретные блокеры. Без изменения production runtime, схемы БД, lifecycle
contracts, System Development Context, без новых крупных подсистем.

---

## 19. Итоговая рекомендация

**PARTIAL — REQUIRED DECISIONS.** P0.1/P0.1R документация принята (ACCEPTED);
P0.2a Measurement Setup — GO (владелец); P0.3a Free Component Baseline — GO (владелец);
оптимизации O1–O7 — HOLD; Local Runtime — out of scope. Приоритет аудита смещён на
Managed Agent Effectiveness и Failure Analysis (см.
`evidence/managed-agent-effectiveness-analysis.md`). Фикстуры D1–D3 зафиксированы на
коммите `7610c7238` (изолированные клоны); исполнимый бюджет Economy Pilot
утверждён как предварительный верхний ориентир; benchmark scripts собраны и
пройден бесплатный smoke check. Gate остаётся условным до: утверждения владельцем
полного бюджета P0.2–P0.3 с денежным потолком и stop-loss; получения read-only
доступа к стенду (G6); утверждения model deployments и тарифов. Владельцу требуется
утвердить: вариант бюджета, программу измерений, фикстуры, а также разрешить/запретить
production instrumentation. Остановиться на повторном Owner Measurement Readiness Review.

**Branch:** `p0-1-measurement-readiness` | **Base SHA:** `7610c7238` | **Head SHA:** `3a4985c6e`.
Draft MR `920c7d2f-79ed-4906-ab90-18d04e512eb7` (open, MERGEABLE, no gate reasons) в master
с записанным EAP write trace. Слияние — только человеком (владелец/ревизор);
агент не сливает свой MR.
