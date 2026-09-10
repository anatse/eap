## Как читать этот файл

Модель — по самой трудной под-задаче. «Opus → Sonnet» означает развилку внутри
задачи: её называет и записывает в `design.md` Opus, дальше работа на Sonnet.
Правила выполнения — общие для проекта (`openspec/project.md`), здесь не
дублируются. Каждая задача называет, от чего зависит и ловушку, из-за которой
провалится тихо.

Change самодостаточен, ни от кого не зависит. Опирается на принятую правду
`agent-native-sdd` (REQ-AGENT-SDD-009/010/027/028/029) и на инструмент
`get_working_agreement` (архив `add-working-agreement-tool`).

Стенд: полный (Postgres, Kafka, Vault transit, k8s) — enforcement трогает пути,
которые проверяются только против реальной БД. `max_connections` Postgres на
стенде уже 400.

## Развилки

P2 и P3 решены пользователем (`design.md` Р2, Р3): отклонение — настройка уровня
репозитория с умолчанием «запрещать» (механизм `working_agreement_declaration` /
`org_branch_protection_default`); `operations` — именованный
`repository_change` вида `operations`, заводится явным обращением агента, задача
на каждый пункт ad-hoc работы. Остаточные под-вопросы — внутри задач 1.5 и 2.1.

## Реализация

### Enforcement на записи

- [x] 1.1 Характеризующий тест
  `an_agent_token_write_without_a_run_currently_succeeds_and_leaves_an_untraced_provenance_row`:
  агентский `propose_file_change` без триплета проходит, `agent_provenance` — все
  trace-колонки NULL. Красное. Задачей 1.3 переписан в утверждение отказа
  (`an_agent_token_write_without_a_run_is_rejected_and_the_message_names_the_missing_run`)
- [x] 1.2 / 1.3 Enforcement в `crates/agentgw`: `AgentGateway::enforce_agent_write_trace`
  — при `TokenKind::Agent` резолвит `agent_write_trace_policy`; если `required` и
  нет `agent_run_id` → отказ «open one with create_agent_run», если нет
  `repository_change_id`/`agent_task_id` → отказ «pass … for the task this Agent
  Run is working» (REQ-AGENT-SDD-038, два разных сообщения). Вызывается из
  `propose_file_change` и из **общего** `open_one_merge_request` (покрывает и
  `open_change_set`). Человеческий токен не затронут. Разрешённый источник
  пишется в `agent_provenance.trace_policy_source` (миграция `0100`).
  Тесты: `an_agent_token_write_without_a_run_is_rejected…`,
  `a_repository_that_turned_the_trace_requirement_off…`. Регресс 16 тестов
  снят: тест-харнесс сеет deployment-уровень `required = false`
  (`relax_agent_write_trace_for_tests`), тесты enforcement явно opt-in репо/орг
  уровнем
- [x] 1.4 `commit_workspace_changes`: тот же `enforce_agent_write_trace` с
  `run.agent_task_id` и `repository_change_id` от workspace; `trace_policy_source`
  в провенанс
- [x] 1.5 Настройка «требовать след», умолчание — «запрещать». Развилка снята
  (Opus, `design.md` Р2): **отдельная таблица** `agent_write_trace_policy`
  (миграция `0099`, форма CHECK как у `0098`, deployment-scope сразу), свой
  резолвер в `crates/metadata` (`{required, source}`, идиома `nlevel DESC`, ~25
  строк, не обобщение working-agreement). Enforcement 1.2–1.4 читает действующее
  значение и пишет его вместе с источником в след — **Sonnet**. Ловушки:
  «нет нигде» = требовать — это fallback резолвера, не DEFAULT в БД, отдельный
  юнит-тест; строки орг-уровня фильтруют `repo_id IS NULL` (синтетические
  repo-узлы в `organization`, changelog `0039`)
- [x] 1.6 Человеческий токен на всех трёх инструментах не затронут — один тест,
  явно проверяющий, что запись человеком без следа проходит — **Sonnet**

### Постоянный `operations` репозитория

- [x] 2.1 Развилка снята Opus (`design.md` Р3): **столбец `kind` на
  `repository_change`**, `spec_change_id` nullable. Миграция `0101`:
  `kind IN ('spec','operations')`, `CHECK ((kind='spec') = (spec_change_id IS NOT NULL))`,
  `CHECK (kind<>'operations' OR status='IN_PROGRESS')` (COMPLETED/VERIFIED/MERGED
  непредставимо), `UNIQUE(repo_id) WHERE kind='operations'`; `0070`
  биусловный chk ослаблен до `spec_change_task_id IS NULL OR repository_change_id IS NOT NULL`.
  `SpecStore::ensure_operations_change` + `OperationsChange`. `spec_traceability_trigger`
  фильтрует `spec_change_id IS NOT NULL`. Невидимость `list_spec_changes` —
  структурная (нет join через `spec_change`), не фильтром — **Sonnet**
- [x] 2.2 Инструмент `ensure_operations_change(repo_id)` — идемпотентный
  (`ON CONFLICT (repo_id) WHERE kind='operations' DO NOTHING`), `Action::Write`,
  в `AGENT_RUN_TOOLS`. Тест
  `the_operations_change_carries_ad_hoc_agent_work_through_the_trace_enforcement`
  проверяет два вызова → один id — **Sonnet**
- [x] 2.3 Ad-hoc правка сквозным тестом: `ensure_operations_change` →
  `create_task(repository_change_id=ops)` (`CreateTaskParams` получил поле;
  проверяется, что это именно operations-change репо) → `create_agent_run` под
  задачу → `propose_file_change`+`open_merge_request` со следом проходят;
  `agent_provenance` MR несёт триплет. `validate_artifact_trace` получил
  kind-ветку: `spec` требует `spec_change_task_id`, `operations` — его отсутствия;
  реальные адоптированные задачи не ослаблены — **Sonnet**
- [~] 2.4 `get_change_trace`/`coordinated_change` для operations-MR: у operations
  нет `system_id`/`slug`, поэтому `coordinated_change` даёт `null` (принятая
  оговорка Opus, `design.md` Р3). След при этом полон в `agent_provenance` (тест
  2.3). Репо-скоупная витрина operations — отдельный follow-up, не в этом change

### Agent Run открывает агент

- [x] 3.1 Тест `an_agent_developer_token_opens_its_own_run_with_no_human`:
  агентский Developer-токен делает `ensure_operations_change` → `create_task` →
  `create_agent_run` под задачу без человека; строка `agent_run` привязана к
  субъекту агента и к задаче. Кода менять не пришлось — `create_agent_run` уже
  требовал лишь `Action::Write` — **Sonnet**
- [x] 3.2 Покрыт существующим
  `mcp_agent_run_human_gate_requires_human_approval_and_resumes_afterward`:
  high-risk write → `escalate` → run `waiting_human` → self-approval агента
  отклонена → человек одобряет → возобновление. Это и есть REQ-AGENT-SDD-010
  «Risk approval gates the start of work» — **Sonnet**
- [x] 3.3 MODIFIED REQ-AGENT-SDD-010: сценарии «An agent opens its own run»
  (тест 3.1) и «Risk approval gates the start of work» (тест 3.2) сверены с
  реальным поведением — **Sonnet**

### Доставка на старте

- [x] 4.1 `openspec/config.yaml: context` — порядок теперь 10 шагов: новый
  шаг 6 «Привязка» (adopt ЛИБО ensure_operations_change + create_task →
  create_agent_run), шаг 7 «Написать» несёт триплет, шаг 8 «Предложить» с тем же
  следом, шаг 9 «Записать и завершить» (+ complete_task/release_task).
  «СВОЙ MERGE REQUEST НЕ СЛИВАЮТ» на месте. Тест
  `mcp_get_working_agreement_carries_the_repositorys_own_working_order` расширен
  (`ensure_operations_change`, `create_agent_run` в порядке) — **Sonnet** (петля
  уже решена P3/P4, текст — разворачивание готового)
- [x] 4.2 `instructions`: добавлена фраза — агентская запись без Agent Run и
  адоптированной задачи отклоняется, и человек для этой последовательности не
  нужен. Тест `mcp_initialize_hands_the_client_instructions_pointing_at_the_working_agreement`
  расширен — **Sonnet**
- [x] 4.3 `IMPLEMENTATION_PRINCIPLES.md` §5a «Agent work is attributed to a task
  and a run» (петля по порядку); `self-ident.md` — запись в change log
  2026-09-10 — **Sonnet** (вместо Haiku — контекст уже загружен)

## Демонстрация и свидетельства

- [x] 5.1 Тест `a_naive_agent_produces_a_traced_merge_request_from_the_tool_interface_alone`:
  агент подключается, читает `instructions` и `get_working_agreement`, видит в
  порядке шаг «Привязка», пробует записать без следа → отказ, следует порядку
  (`ensure_operations_change` → `create_task` → `create_agent_run` → write) →
  MR со следом; `agent_provenance` MR несёт триплет. Фикстура — реальный
  `openspec/config.yaml`. Ни одного чтения файла репозитория, ни одной подсказки
  человека. (В `get_change_trace` operations-MR не виден — оговорка 2.4; след
  проверяется на `agent_provenance`.) — **Sonnet**
- [x] 5.2 Структурно вперёд-действующее: `0100` добавляет
  `agent_provenance.trace_policy_source` nullable без DEFAULT и без backfill,
  `0101` даёт `kind DEFAULT 'spec'` существующим `repository_change`. Enforcement
  — только на записи (`enforce_agent_write_trace` в момент вызова инструмента),
  ни одного прохода по историческим строкам. MR этой и прошлых сессий без следа
  остаются как есть; новый агентский write без следа отклоняется. Тест
  `an_agent_token_write_without_a_run_is_rejected…` + human-путь
  `a_human_token_write_without_a_trace_is_never_rejected` — **Sonnet**
- [x] 5.3 `openspec/project.md`: запись в «Change'ы в работе». Слияние дельты
  (REQ-AGENT-SDD-035…038 + MODIFIED 010) в `openspec/specs/agent-native-sdd/spec.md`
  и счётчики (34 → 38) — при архивации, когда весь стек влит — **Sonnet**
