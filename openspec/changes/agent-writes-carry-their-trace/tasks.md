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

- [ ] 2.1 `repository_change` вида `operations`: столбец/enum `kind` на
  `repository_change` (или отдельная таблица — развилка внутри, смотреть, как
  `repository_change` различает адоптированные change'ы и трогает ли это
  `get_change_trace`/`coordinated_change`), освобождение от правила архивации,
  репозиторий в `crates/metadata` — **Opus → Sonnet**. Ловушка: `operations` не
  должен выглядеть как обычный change в `list_spec_changes` и не должен
  сообщаться завершённым
- [ ] 2.2 Инструмент `ensure_operations_change(repo_id)` — идемпотентный,
  `Action::Write` (не admin), вызывается агентом, возвращает id постоянного
  change — **Sonnet**. Ловушка: два параллельных вызова не должны завести два
  `operations` на один репо
- [ ] 2.3 Ad-hoc агентская правка: `ensure_operations_change` → `create_task`
  под него на этот пункт работы → `create_agent_run` → правка → MR со следом,
  MR виден в `get_change_trace` — сквозной тест — **Sonnet**. Зависит от 2.1, 2.2
- [ ] 2.4 `get_change_trace` и `coordinated_change` на детали MR показывают
  ad-hoc MR через задачу `operations` так же, как MR обычного change — **Sonnet**

### Agent Run открывает агент

- [ ] 3.1 Тест: агентский токен (роль Developer) вызывает `create_agent_run`
  под адоптированную задачу без предварительного создания run человеком —
  **Sonnet**. Ловушка: `create_agent_run` уже требует лишь `Action::Write`;
  задача — доказать тестом, а не менять код, если менять нечего
- [ ] 3.2 Путь, где run без одобренного риска всё же авторизует запись, закрыт:
  тест, что запись под таким run отклоняется до одобрения (REQ-AGENT-SDD-010,
  новый сценарий) — **Sonnet**
- [ ] 3.3 MODIFIED REQ-AGENT-SDD-010: сверить текст сценариев с реальным
  поведением `agent_run_policy_approval` — **Sonnet**

### Доставка на старте

- [ ] 4.1 Порядок работы в `openspec/config.yaml: context` (шаг 7)
  разворачивается в петлю: для изменения контракта поведения — adopt →
  create_agent_run под задачу → claim → правка с триплетом → MR со следом →
  complete; для ad-hoc работы — `ensure_operations_change` → `create_task` на
  пункт → create_agent_run → … Правило «свой MR не сливают» остаётся — **Opus**
  (текст порядка). Ловушка: порядок — на реальных именах инструментов,
  проверить по `tools/list`, что каждое имя существует
- [ ] 4.2 `instructions` (`#[tool_handler(instructions = ...)]`) получает фразу,
  что агентская запись без Agent Run и адоптированной задачи отклоняется —
  указатель, не копия — **Sonnet**. Тест на реальном `initialize`
- [ ] 4.3 `openspec/self-ident.md` / `IMPLEMENTATION_PRINCIPLES.md` —
  повествовательная форма петли — **Haiku**

## Демонстрация и свидетельства

- [ ] 5.1 Сквозной прогон: агент, ничего не знающий о проекте, из
  `initialize` + `tools/list` + `get_working_agreement` доходит до merge request
  со следом, и MR виден в `get_change_trace` — **Sonnet**. Тот же вид теста, что
  1.8 у `add-working-agreement-tool`
- [ ] 5.2 Проверить, что четыре MR этой сессии (`test-suite-green`,
  `working-agreement-verify`, `archive-fixup`, и этот) задним числом **не**
  переписываются — правило действует вперёд, исторические MR без следа остаются
  как есть, но новый агентский MR без следа платформа отклоняет — **Sonnet**
- [ ] 5.3 `openspec/project.md`: счётчики capability (`agent-native-sdd`
  34 → 38), запись в реестр change'ов — **Sonnet**
