# Решения по реализации

## Р1. Барьер ставится на записи, а не только на merge request

**Решение:** отклонять агентский вызов без следа в `propose_file_change` и
`open_merge_request` (и подтвердить уже существующее требование в
`commit_workspace_changes`). Не только на `open_merge_request`.

**Почему.** `open_merge_request` — последний шаг; если барьер только там, агент
уже наработал ветку сырыми `propose_file_change`, и «привязать к задаче» задним
числом — это ручная операция ровно того рода, которую change убирает.
REQ-AGENT-SDD-010 говорит о гранте, ограниченном задачей, — грант проверяется на
*каждом* использовании, то есть на записи, а не на её оформлении. Пользователь
выбрал этот вариант явно.

**Цена.** Шире по коду: три инструмента вместо одного, и `propose_file_change`
сегодня — единственный способ для агента положить артефакт, поэтому регресс
здесь ломает весь агентский путь. Тесты — на каждый из трёх, красный увиден до
зелёного.

## Р2. Жёсткость: настройка уровня репозитория, по умолчанию запрещает (решено)

**Решение (пользователь, эта сессия):** отклонение агентской записи без следа —
**действующая настройка репозитория**, значение по умолчанию — **запрещать**
(отклонять). Репозиторий может явно её отключить; пока не отключил — правило
действует.

**Механизм — тот же, что у рабочего соглашения и branch protection**
(`org_branch_protection_default` + переопределение на репозитории,
`working_agreement_declaration`): значение по умолчанию на организации,
переопределение на репозитории, ближайший предок выигрывает
(`o.path @> ro.path ORDER BY nlevel(o.path) DESC`). «Умолчание умолчаний», когда
не объявлено нигде, — **запрещать**.

**Хранение — отдельная таблица (решено, Opus, эта сессия).** Ранняя редакция
предполагала «булев столбец на существующей строке уровня». Проверка всех
changelog'ов: строки настроек, к которой булев флаг лёг бы, **нет** —
`repository` несёт `visibility`/`archived_at`/`description`/fork-колонки,
`organization` — `kind`/`architecture_doc`/`repo_id`; таблиц
`repository_settings`/`organization_settings` не существует. «Столбец на
существующей» — это два ad-hoc nullable-boolean на двух несвязанных ядровых
таблицах с неявной трёхзначностью (`NULL` = наследовать) и без места под
`updated_at`/`updated_by`. Отдельная таблица `agent_write_trace_policy` —
меньшая миграция с лучшим provenance:

- `agent_write_trace_policy(id, scope CHECK IN ('deployment','organization','repository'), org_id, repo_id, required BOOLEAN NOT NULL, updated_at, updated_by)` — та же форма CHECK, что у `0098`. **Deployment-scope включается сразу** (`org_id`/`repo_id` оба NULL): пропустить и добавить позже — это вторая миграция.
- **`organization` содержит синтетические repo-узлы** (`repo_id IS NOT NULL`, changelog `0039`). Строки орг-уровня и любой их листинг MUST фильтровать `repo_id IS NULL`, иначе одна настройка получает два написания на repo-уровне.
- **Резолвер — свой тип в `crates/metadata`**, не обобщение
  `PostgresWorkingAgreementDeclarationRepository::resolve_layers_for` (там основной
  объём — группировка text-слотов в слои; булеву нужно «ближайшее объявленное
  значение и его источник», один запрос ~25 строк). Копируется идиома, не код.
  Возвращает `{ required: bool, source: Repository | Organization(path) | Deployment | Default }` — чтобы сообщение отказа и UI называли, откуда правило.
- **«Нет нигде» = требовать — это fallback резолвера, не DEFAULT в БД.**
  Отдельный юнит-тест ровно на это.
- Резолюция — на каждой агентской записи (три инструмента), один лишний запрос
  на запись, без кеша, сознательно.
- Действующее значение **и его источник** пишутся в след записи — репозиторий с
  выключенным правилом виден, а не молчит.

**Почему не безусловно.** Внешний репозиторий, не принявший spec-driven вовсе,
под безусловным правилом заблокирован для агентов до первой адопции. Настройка
даёт ему выход, не ослабляя дожофуд: там она остаётся включённой (умолчание).

**Почему умолчание — «запрещать», а не «разрешать».** Инвариант, который
включают вручную, не включит никто; тот же довод, что за «отклонять всегда».
Репозиторий, которому правило мешает, отключает его сознательно и это видно.

**Что это требует.** У агента всегда должна быть задача, которую можно claim'ить
(Р3), и возможность самому открыть run (Р4). Без обоих «по умолчанию запрещать»
превращается в «агент не может работать в новом репозитории».

## Р3. Постоянный «operations» — откуда берётся задача для ad-hoc работы (решено)

**Решение (пользователь: вариант C; заведение — явным действием; пункты работы
различаются; действие совершает агент):**

- **Стоящий `repository_change` вида `operations` на репозиторий** — *не* каталог
  `openspec/changes/operations/` в дереве (никогда не архивируется — конвенция
  «архивируется, когда tasks.md полон» к нему неприменима) и не «синтетический из
  ничего» скрытно. Это именованная строка `repository_change` с
  `kind = 'operations'`, не порождённая `spec_change`, освобождённая от правила
  архивации.
- **Заводится явным обращением, предпочтительно агентом.** Новый инструмент
  (рабочее имя `ensure_operations_change(repo_id)`) или явная ветка
  `adopt_spec_change` — идемпотентный, `Action::Write` (не admin), возвращает id
  постоянного change. Не автопровижн на первом write: пользователь хочет, чтобы
  это было видимое отдельное действие.
- **Задача на пункт работы, не одна вечная.** Под `operations` агент делает
  `create_task` на каждый пункт ad-hoc работы (правка тестов — одна задача,
  фикс инфры — другая), затем `create_agent_run` под неё. Запуски различаются в
  таймлайне; `claim` вечной задачи как lock не годился бы — параллельная ad-hoc
  работа встала бы в очередь.

**Почему не «всё — это change» (вариант A).** `openspec/changes/<slug>/` на
каждую однострочную правку тестов — каталог, proposal, дельта «требования не
меняются», адопция на каждый фикс. Трение, которое остановит агента раньше, чем
инвариант принесёт пользу.

**Почему не «run без задачи» (вариант B).** Тогда `repository_change_id` и
`agent_task_id` снова `Option`, и `validate_artifact_trace` теряет смысл для
ad-hoc работы. C держит одну форму следа для всей агентской записи.

**Под-вопрос 2.1 решён (Opus, эта сессия): столбец `kind` на `repository_change`,
`spec_change_id` становится nullable.** Каждый System-путь чтения доходит до
`repository_change` через `JOIN spec_change ON sc.id = rc.spec_change_id` по
`(system_id, slug)` (`list_repository_changes`, `advance_repository_change`,
`reconcile_repository_change`, `mark_repository_change_in_progress`,
`spec_traceability`, `coordinated_change_for`, join'ы workspace). Строка с
`spec_change_id IS NULL` невидима им всем **бесплатно** — ни одного
`WHERE kind <> 'operations'` добавлять и потом не забыть. Отдельная таблица
(вариант B) заставила бы ветвиться каждого потребителя `repository_change_id`
(`agent_run`, `agent_provenance`, `agent_task`, `agent_workspace_repository`).
Зарезервированный `spec_change` (вариант C) кладёт фальшивую строку в таблицу,
которую `replace_changes` целиком удаляет и пересоздаёт при импорте.

Миграция (`0101`):
- `repository_change`: `spec_change_id` → nullable; `kind TEXT NOT NULL DEFAULT 'spec' CHECK (kind IN ('spec','operations'))`; `CHECK ((kind='spec') = (spec_change_id IS NOT NULL))`; `CHECK (kind <> 'operations' OR status = 'IN_PROGRESS')` — «COMPLETED/VERIFIED/MERGED» для operations непредставимо; `UNIQUE (repo_id) WHERE kind='operations'` (частичный индекс, т.к. `UNIQUE(spec_change_id, repo_id)` не ограничивает NULL).
- `0070`: биусловный `agent_task_spec_links_pair_chk` ослабляется до
  `CHECK (spec_change_task_id IS NULL OR repository_change_id IS NOT NULL)` —
  operations-задачи несут `repository_change_id` без `spec_change_task_id`.

Не трогается: `list_repository_changes`, `advance_repository_change`,
`reconcile_repository_change`, `mark_repository_change_in_progress`,
`replace_changes`, `lifecycle_blockers`, `repository_change_response`,
`list_spec_changes`, `adopt_spec_change`, `get_change_trace`,
`coordinated_change_for`. `StoredRepositoryChange.spec_change_id` остаётся
не-`Option` (join'ы гарантируют non-NULL).

Новое: `SpecStore::ensure_operations_change(repo_id)` (идемпотентно,
`INSERT ... ON CONFLICT ... DO NOTHING` + `SELECT`); `AgentTaskRepository::create`
получает `repository_change_id: Option<Uuid>`; инструмент
`ensure_operations_change` (`Action::Write`).

`validate_artifact_trace`: запрос `SELECT repo_id, kind FROM repository_change
WHERE id = $1`; при `kind='spec'` — прежняя проверка `task.spec_change_task_id.is_none()`
(отказ), при `kind='operations'` — обратная (`spec_change_task_id` MUST быть None) +
те же `task.repo_id`/`task.repository_change_id`. Реальные адоптированные задачи не
ослаблены.

**Оговорки (design):**
- Ослабление биусловного CHECK в `0070` — реальное послабление схемы; инвариант
  теперь наполовину в SQL, наполовину в kind-ветке `validate_artifact_trace` —
  тестировать обе стороны.
- У operations-change нет `system_id`/`slug` → ad-hoc работа **невидима
  `get_change_trace` и `coordinated_change`** (operations-MR даёт `null`).
  Репо-скоупная витрина operations — follow-up.
- `spec_traceability_trigger.rs:87` `EXISTS(SELECT 1 FROM repository_change WHERE
  repo_id=$1)` сработал бы для репо только с operations → добавить
  `AND spec_change_id IS NOT NULL`.
- `agent_workspace.spec_change_id` — `NOT NULL` → `commit_workspace_changes`
  непригоден для operations-работы. **Принято:** ad-hoc агент пишет только через
  `propose_file_change`; workspace остаётся для координированных spec-change.
- `agent_provenance` растёт неограниченно под одной незакрывающейся строкой —
  любое чтение таймлайна по ней должно пагинироваться.

## Р4. Agent Run открывает агент (принято)

**Решение (пользователь):** `create_agent_run` вызывается агентским токеном без
предварительного создания run'а человеком. Человек участвует только там, где
риск-политика требует одобрения — тогда run в состоянии ожидания, работа не
начата (REQ-AGENT-SDD-010, сценарий «Out-of-scope access is denied»,
`agent_run_policy_approval`).

**Что уже есть.** `create_agent_run` (`crates/agentgw/src/lib.rs:7783`) требует
`Action::Write` на репозитории — не admin. Агентский токен с ролью Developer его
проходит. То есть послабление в основном уже действует; задача — убедиться в
этом тестом и закрыть путь, где run без одобренного риска всё же начинает
работу.

**REQ-AGENT-SDD-010 переписывается**, а не дополняется: сценарий «an authorized
human starts a run» становится «an authorized actor (agent or human) opens a
run; risk approval, where required, gates work start».

## Р5. `TokenKind::Agent` — надёжный ли это признак

**Решение:** да, `authenticate_with_kind` (`:1239`) уже даёт реальный
`auth::pat::TokenKind` из строки PAT (Phase 7A), и `submit_review` уже ветвится
по нему для `author_kind`. Тот же механизм.

**Граница.** Человек, работающий через агентский харнесс с человеческим PAT,
под правило не попадёт — и это верно: правило про то, *чей* токен, а не *кто за
клавиатурой*. Агентский харнесс, которому выдали человеческий токен, — это
неверная выдача токена, отдельная проблема, не эта.

## Р6. Доставка на старте — порядок и `instructions`

Порядок работы в `openspec/config.yaml: context` (шаг 7 сейчас) разворачивается в
петлю: **adopt_spec_change** (или claim под `operations`) → **create_agent_run**
под задачу → **claim_task** → работа (`propose_file_change` с `agent_run_id` +
триплетом) → **open_merge_request** с тем же следом → **complete_task**. Правило
«свой MR не сливают» остаётся.

`instructions` (`crates/agentgw`, `#[tool_handler(instructions = ...)]`) получает
одну фразу: агентский merge request и агентская правка файлов без Agent Run и
адоптированной задачи платформой отклоняются — начни с `get_working_agreement`.
Текст — указатель, не копия порядка (REQ-AGENT-SDD-031).

**Проверка (задача 3.1):** агент, ничего не знающий о проекте, из одного лишь
`initialize` + `tools/list` + `get_working_agreement` доходит до MR со следом, и
MR виден в `get_change_trace`. Тот же вид сквозного теста, что 1.8 у
`add-working-agreement-tool`.
