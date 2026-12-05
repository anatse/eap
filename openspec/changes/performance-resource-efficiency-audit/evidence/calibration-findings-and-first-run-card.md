# Calibration Findings & First-Run Card (P0.3a → calibration)

Основание: Owner Decision — Managed Calibration Preparation ACCEPTED;
Existing Deployment Resolution GO; модель `deepseek-v4.1-flash-1017`;
один платный диагностический запуск — HOLD до подтверждения deployment,
исполнимого бюджета и готовности evidence capture.

## 0. Версии (фиксировано, не смешивать)

- **Живая платформа** (на которой ведутся исследования): `git_sha`
  `acf2c34de3c42f27fff36814404decc6d354fd79`, `schema_head` 0252,
  `built_at` 2026-12-05T14:52:02Z, `version` 0.0.0.
- **База моей worktree** (для benchmark fixture и анализа кода): `7610c7238`
  (master на момент P0.1). Между ними есть коммиты (в т.ч. sweep брошенных runs,
  см. §F1/§lifecycle в calibration-preparation.md). Поведение живой платформы
  не выдавать за нормативный контракт `7610c7238`.
- **Benchmark fixture SHA:** `7610c7238`.

## 1. Findings

### F1 — (переклассифицировано) ошибка использования MCP, НЕ архитектурный дефект EAP

**Владелец подтвердил:** просмотр model catalog работает **без Admin** при
корректном `organization_id`. Модели подключены (осн. `deepseek-v4.1-flash-1017`).

**Переклассификация:** то, что ранее выглядело как «пустой каталог» / «нужен
Admin», — **моя ошибка использования MCP**, не дефект EAP. Разбор:
1. **Неверное определение organization scope.** Передавал `organization_id =
   0411f04d…` (это id организации **System**, пустой) вместо org-владельца
   репозитория. Корректный org id «Unclaimed» = `71bfb26b-71d2-48c4-aa13-3eba67e0517c`
   (получен от владельца) — с ним `list_model_catalog` возвращает 45 сущностей
   **без Admin**.
2. **Неверная интерпретация пустого ответа.** Пустой список по системной org я
   принял за отсутствие моделей, не проверив, что org правильная.
3. **Неверная интерпретация требований авторизации.** Ошибку «not authorized to
   administer» (по repo_id, который вообще не org id) я трактовал как требование
   Admin для **просмотра**. Фактически Admin нужен только на **конфигурацию
   провайдеров**; просмотр — без Admin.
4. **Лишние циклы Owner Review** возникли вследствие этих ошибочных выводов
   (владелец дважды корректировал: «модели подключены» и «админ не нужен»).

**Проверка достаточности документации/описаний MCP tools:** частично.
- Описания инструментов говорят «for an organization the caller administers» —
  слово «administers» подтолкнуло к выводу об Admin; явного «просмотр не требует
  Admin» нет.
- **Нет способа узнать organization id репозитория через MCP**: `list_repositories`
  отдаёт только `{id, path}`, `list_capabilities`/`ensure_system_for_repository`
  дают system_id (org System), а не org репозитория. Это **наблюдение о
  discoverability**, а не архитектурный дефект; реализацию не инициировать.

**Effective Execution Configuration Discovery** — оставить **предварительной
гипотезой** (лучшая обнаружимость org scope/эффективной конфигурации через MCP);
реализацию не инициировать.

**Итог:** F1 закрыт как usage error. Модели читаются без Admin по org
`71bfb26b…`; RBAC не расширять, модели не регистрировать, конфигурацию не менять.

### Execution Configuration (получено через MCP, org `71bfb26b…`)

**Provider:** `deepseek` v4 — `kind=openai-compatible`, `base_url=https://ai.starimg.ru/v1`,
`external=true`. `list_provider_models(deepseek)` → «provider unavailable: model
list endpoint could not be reached» (живой список моделей провайдера недоступен из
сервера; model_id берётся из deployment).

**Deployment для `deepseek-v4.1-flash-1017`:**
| slug | ver | model_id | caps | ctx_mode | max_out | token_limit | max_conc | mode |
|---|---|---|---|---|---|---|---|---|
| ab-flash-compiled | 17 | deepseek-v4.1-flash-1017 | tool_calling, streaming | compiled | null | null | 1 | enforce |
| deepseek-v4-flash | 11 | deepseek-v4.1-flash-1017 | tool_calling, streaming, agent:deepseek-v4-flash, agent:deepseek | — | null | null | 3 | enforce |
| ab-flash-legacy | 7 | deepseek-v4.1-flash-1017 | tool_calling, streaming | legacy | null | null | 1 | enforce |
- `output_cap_parameter=max_tokens`; `input_budget=null`; `context_window` в теле
  deployment **отсутствует** (не экспонируется через каталог); `token_limit=null`.

**Worker profiles (8), coding-релевантные:** `ab-coding-compiled` v5 (image
`mwa-loc`), `openai-compatible-coding-worker` v73 (`mwa-bea9549cf`), `ab-advisor-off`
v2 / `ab-advisor-on` v2 (`mwa-loc`), `ab-coding-legacy` v4 (`mwa-make4`).
Эффективные настройки harness (тело профиля): `deadline_seconds 1800`,
`max_model_rounds 32` (ab-coding/ocw) / 48 (ab-advisor-off), `max_tool_calls 256` /
384, `max_attempts 3`, `isolation standard`, `service_account managed-agent-worker`,
`allowed_tools ["*"]`, advisor deployment `deepseek-v4-pro`.

**Runtimes (role coding):** `ab-coding-compiled-runtime` v17 → deployment
`ab-flash-compiled`, profile `ab-coding-compiled` **v3** (mismatch с v5);
`openai-compatible-coding-worker-coding-qwen-coder` v51 → `deepseek-v4-flash`,
profile v73; `ab-advisor-off-runtime` v2 → `ab-flash-compiled`; `ab-advisor-on-runtime`
v2; `ab-coding-legacy-runtime` v7 → `ab-flash-legacy`.

**Assignments (единственный):** profile `openai-compatible-coding-worker` v73,
scope **repository `d3b25498…` = `showcase-session-auth`**, effect allow, enabled.

**Алгоритм разрешения (`crates/agent-controller/src/lib.rs:1367 assignment_allows`):**
1) org-изоляция: если у runtime задан organization_id и он ≠ org запроса → отказ;
2) фильтр assignments по `profile_id`+`profile_version` и scope (repository:
`repo_id==request.repo_id`; organization: `org==request.org`);
3) если `assignments` пуст → **allow-all** (dev-режим);
4) иначе: любой Deny-матч → false; любой Allow-матч → true; по умолчанию false.
**Пересечение**: deny имеет приоритет; allow-матч включает; при непустом каталоге
без матча — запрет.

**Следствие для нашего репозитория:** каталог непуст (1 assignment для
`showcase-session-auth`), у `enterprise-git-platform` (`b55623ed`) **совпадающего
assignment нет** → `assignment_allows` вернёт false для всех coding-профилей →
**managed-dispatch на `enterprise-git-platform` заблокирован**.

### F2 — потолок list_agent_runs 200 записей без пагинации


**Наблюдение.** `list_agent_runs(limit=200)` и `limit=500` возвращают 200;
`offset=200`/`before` игнорируются — та же первая страница. Окно упорядочено по
recency; старые runs вытесняются (managed `ab9e762d` у края окна → выпал).
**Влияние на агента:** исторические managed runs за окном 200 недоступны.
**Влияние на владельца:** нельзя аудировать старые managed runs постфактум.
**Доказательность:** CONFIRMED (поведение инструмента).
**Причины:** ограничение MCP-tool (НЕ обязательно ретенция БД); пагинация не
реализована в исследованном инструменте.

### F3 — нестабильная доступность исторического Agent Run Journal

**Наблюдение.** `get_agent_run`/`get_agent_run_journal` для managed `ab9e762d`
в один момент вернули OK (journal 5 записей), через минуты — транзиентный 404,
затем запись выпала из окна. Внешние runs (`c13c8288`, `5b29d734`) оставались
доступны (`get_agent_run` OK, journal 0 записей).
**Влияние на агента:** постфактум-форензика managed run ненадёжна.
**Влияние на владельца:** диагностика не должна опираться на post-hoc retrieval.
**Доказательность:** PROBABLE (наблюдаемая нестабильность; точная причина —
окно/ретенция/флап API — не установлена без server-side доступа).
**Причины:** кандидаты — recency-окно 200 + ретенция + транзиентные сбои API.

## 3. Существующий deployment — резолюция (Existing Deployment Resolution)

Полные данные deployment/provider/profile/runtime/assignment и алгоритм
разрешения — выше, раздел «Execution Configuration» (получено через MCP, org
`71bfb26b…`, без admin). Кратко и что осталось:

1. Модель `deepseek-v4.1-flash-1017` доступна через deployment `ab-flash-compiled`
   v17 / `deepseek-v4-flash` v11 / `ab-flash-legacy` v7 (provider `deepseek`).
2. **Бюджет не задан** (`token_limit: null`, `max_output_tokens: null`) —
   технического денежного/token stop-loss нет.
3. Встроенные лимиты coding-профиля: `deadline_seconds 1800`, `max_model_rounds
   32–48`, `max_tool_calls 256–384`, `max_attempts 3`.
4. **Assignment (единственный) — для repo `showcase-session-auth` (`d3b25498…`)**;
   у `enterprise-git-platform` совпадающего assignment нет → `assignment_allows`
   вернёт false → managed-dispatch на нём заблокирован.

### Недоступно через MCP (нужно от владельца/внешне, НЕ запрашивать через tools)
- **Тариф** `deepseek` (input/output) — в каталоге/provider-API нет; без него
  точный денежный потолок одного run не вычислить.
- **Context window** модели — в теле deployment отсутствует; эффективный вход
  ограничен harness-контекстом/`context_mode`, а не явным полем.

### Решения владельца (не автоматические)
1. **Репозиторий для run:** (a) `showcase-session-auth` (assignment есть) с
   эквивалентным D2 red→green fixture; либо (b) назначить coding-профиль на
   `enterprise-git-platform` (изменение конфигурации — вне HOLD, решение владельца).
2. **Тариф/денежный потолок:** подтвердить тариф или явно принять остаточный риск
   (один run + немедленная остановка, без token budget).
3. **Лимиты run:** принять встроенные лимиты профиля (30 мин / 32 раунда / 256
   tool calls / 3 attempts) как реальный бюджет — вместо декларативных 30/80/0,
   которые профиль не обеспечивает.





## 4. D2 fixture — принят (scope уточнён)

- Repository: изолированный `enterprise-git-platform`; baseline SHA `7610c7238`.
- Модель: `deepseek-v4.1-flash-1017` (существующий deployment).
- Дефект: извлечение зависимости из реальной строки `tasks.md` change
  `propose-onto-existing-branch`.
- Acceptance test (неизменяемый): `crates/spec/tests/task_line.rs::every_real_line_with_a_dependency_clause_yields_dependencies`
  — **воспроизводимый FAIL на `7610c7238`** (проверено), PASS после исправления.
- **Допустимый scope изменения реализации:** только код извлечения зависимости
  в `crates/spec` (парсер строки задачи) и его вспомогательные функции. Тест и
  его ожидания **не меняются**.
- Запрещено: менять ожидаемый результат теста, отключать тест, ослаблять
  assertions, подменять проверку, давать готовое решение в контексте.
- Независимый acceptance: `cargo test -p spec --test task_line` + дополнительные
  проверки затронутой реализации (напр. `cargo check -p spec`, целевые unit-тесты)
  + соответствие scope + неизменность acceptance checks.

## 5. Context Policy (принято)

Первый эксперимент — на **штатном** Context Fabric и штатном формировании
контекста Managed Worker. Контекст вручную не обогащать; подсказок сверх обычной
работы EAP не давать. Сохранять фактический состав контекста и его изменения во
время исполнения (в пределах политики доступа; manifest hash сам по себе
достаточность не доказывает). Если выявится недостаточность контекста — отдельный
эксперимент с изменённым контекстом, не в этом run.

## 6. Реальные token limits и денежный потолок

Прочитано из каталога (org `71bfb26b…`), факты:
- deployment `ab-flash-compiled` / `deepseek-v4-flash` / `ab-flash-legacy`:
  `max_output_tokens: null`, `token_limit: null` — **explicit token budget/limit
  не задан**; `output_cap_parameter: max_tokens` (имя поля лимита ответа);
  `input_budget: null` (у `deepseek-v4-flash`).
- Встроенные лимиты профиля: `deadline_seconds 1800` (30 мин),
  `max_model_rounds 32–48`, `max_tool_calls 256–384`, `max_attempts 3`.
- Тариф (`deepseek`, `https://ai.starimg.ru/v1`) через MCP не отдаётся — нужен
  от владельца или из биллинга провайдера.

Наблюдение исторического managed run `ab9e762d`: input 5352 / output 326
(explore, 10 с).

Следствия:
- Общий отклонённый лимит 6000/4000 **не применяется**.
- Декларативные owner-лимиты 30 model calls / 80 tool calls / 0 retries **не
  обеспечиваются** существующим профилем без изменения конфигурации (HOLD):
  профиль допускает 32–48 раундов, 256–384 tool calls, 3 attempts. Реально
  обеспеченные пределы — лимиты профиля + `deadline_seconds`.
- Денежный stop-loss технически **не обеспечен** (token budget выключен).
  Безопасный способ: ограничить run лимитами профиля (30 мин, 32 раунда,
  256 tool calls, 1 attempt если профиль позволит) + owner monitoring; тариф —
  от владельца для расчёта. **Остаточный риск:** без token budget и при
  неизвестном тарифе денежную стоимость одного run заранее не ограничить жёстко;
  рекомендуется один run + немедленная остановка после него.


## 7. Проверка capture-during-run

Доступно через MCP и подтверждено: `get_agent_run` (статус, usage, outcome),
`get_agent_run_journal` (раунды; для managed пишется — наблюдалось 5 записей),
`list_checkpoints`/`get_checkpoint`. Значит, диагностические данные можно
захватывать **во время** и сразу после run, не полагаясь на post-hoc retrieval
(F3). Отдельные данные, если недоступны, фиксировать как gap.

## 8. Карточка первого запуска (на окончательный Owner GO)

| Параметр | Значение / статус |
|---|---|
| Категория | Managed Coding (не Explore) |
| Fixture | D2, repo `enterprise-git-platform` @ `7610c7238` (изолированный клон) |
| Модель | `deepseek-v4.1-flash-1017` (deployment `ab-flash-compiled`/`deepseek-v4-flash`, provider `deepseek`) |
| Agent profile | `ab-coding-compiled` (image `mwa-loc`) **или** `openai-compatible-coding-worker` (image `mwa-bea9549cf`) |
| Task | фикс red-теста `task_line::every_real_line_with_a_dependency_clause_yields_dependencies` |
| Acceptance | `cargo test -p spec --test task_line` FAIL→PASS; тест неизменен |
| Context policy | штатный Context Fabric, без ручного обогащения |
| model calls | профиль: `max_model_rounds 32` (реально enforced); owner-лимит 30 не enforced без изменения конфигурации |
| tool calls | профиль: `max_tool_calls 256` (реально enforced); owner-лимит 80 не enforced |
| timeout | профиль `deadline_seconds 1800` = 30 мин (совпадает) |
| retries | профиль `max_attempts 3`; owner-лимит 0 не enforced — согласовать |
| token limits | `max_output_tokens: null`, `token_limit: null` (не заданы); output cap = `max_tokens` |
| денежный потолок | тариф от владельца; технически не обеспечен (бюджет выключен) + owner monitoring |
| evidence | capture-during-run: run/journal/checkpoints/acceptance |
| изоляция | изолированный клон; production не менять |
| stop-loss | остановка после одного run; сохранить partial evidence |

### Критическая зависимость: assignment (два варианта запуска)
Единственный assignment — profile `openai-compatible-coding-worker` v73, scope
**repo `d3b25498…` = `showcase-session-auth`** (реальный Rust-репозиторий: Cargo.toml,
`.platform`, architecture.yaml). У `enterprise-git-platform` (`b55623ed…`) assignment
**нет** → `assignment_allows` вернёт false → managed-dispatch на нём заблокирован.

Варианты (решение владельца):
- **A (без изменения конфигурации):** запустить диагностический Coding run на
  `showcase-session-auth` с **эквивалентным D2 fixture** (red→green coding-задача,
  независимый acceptance). Требует определить такой fixture в `showcase-session-auth`
  (инспекция его кода через MCP read-only; точный baseline SHA — при выборе).
- **B (изменение конфигурации, HOLD):** назначить coding-профиль на
  `enterprise-git-platform`, затем запустить D2 на нём @ `7610c7238`.
- **C:** указать другой репозиторий с уже существующим assignment.

Рекомендация: **A** — не требует изменения конфигурации и сохраняет требование
«без production changes»; D2-семантика (red→green + неизменяемый acceptance)
воспроизводится на `showcase-session-auth`.



## 9. Оценка результата (принято)

Раздельно: **Engineering Outcome** PASS/FAIL/INCONCLUSIVE и **Diagnostic Outcome**
PASS/FAIL/INCONCLUSIVE. При неуспехе: последнее успешное действие; первое
подтверждённое отклонение; непосредственная причина завершения; возможная
первопричина; уровень доказательности; минимальный следующий эксперимент. Бюджет
не увеличивать автоматически; модель не менять после первой неудачи без анализа;
к D3 автоматически не переходить.

## 10. Оставшиеся блокеры

1. **Assignment для `enterprise-git-platform` отсутствует** (единственный — на
   `showcase-session-auth`). Нужно решение владельца: run на `showcase-session-auth`
   с эквивалентным D2 fixture **или** назначить профиль на `enterprise-git-platform`
   (изменение конфигурации, HOLD).
2. **Тариф** deployment недоступен через MCP (provider endpoint не отвечает) —
   нужен от владельца для денежного потолка, либо явное принятие остаточного риска.
3. **Context window** модели не экспонируется каталогом — вход ограничен harness-
   контекстом, а не явным полем.
4. Декларативные owner-лимиты 30/80/0 не обеспечиваются профилем (реально 32–48
   раундов, 256–384 tool calls, 3 attempts) — согласовать.
5. F2/F3 — ограничения MCP-инструментов; для будущего run снимаются capture-during-run.
6. G6 (K8s/cgroups) BLOCKED — функциональный запуск не блокирует; CPU/memory/CFS/
   cold-start остаются INCONCLUSIVE.

## 11. Token budget enforcement feasibility (для CONDITIONAL GO)

Владелец: общий бюджет ≤ 1 000 000 токенов (input ≤900k, output ≤100k), одна
attempt, deadline 1800 с, профильные rounds/tool calls, без авто-повторов;
проверить техническую обеспеченность совокупного бюджета.

**Факт по коду (crates/model-core):** пер-ранового token budget **нет**. Бюджет —
**per-deployment token window** (`token_limit` + `token_window_seconds`); admission
резервирует `estimated_input + max_output_tokens` на deployment-окно; при
исчерпании окна — отказ (`BudgetRefused`). Значения `max_output_tokens` (лимит
ответа одного call), context window, совокупный input/output budget, reservation
Gateway, зарегистрированный usage и фактическое списание провайдера — **разные
величины**, не эквивалентны.

**Существующие deployment:** у всех deepseek-деплойментов `token_limit: null`,
`max_output_tokens: null` → **технического cap на 1 000 000 нет**.

**Как обеспечить технически (единственный путь без изменения прод-конфигурации):**
создать **выделенный benchmark-deployment** на существующем provider `deepseek` /
модели `deepseek-v4.1-flash-1017` с `token_limit = 1 000 000`,
`token_window_seconds ≥ 1800` (напр. 3600, чтобы окно не сбросилось посреди run),
`max_output_tokens` (напр. 16000) — тогда все вызовы рана резервируются в этом
окне и при исчерпании 1M дальнейшие вызовы отклоняются. Плюс **изолированный
профиль** с `max_attempts = 1`, `deadline_seconds 1800`, **advisor off**
(иначе advisor-модель `deepseek-v4-pro` списывает токены пакета вне этого окна —
advisor escape), стандартные rounds/tool calls. Плюс runtime (role coding →
benchmark deployment) и benchmark-only assignment на repo.
- Проверено: `create_model_catalog_entity`/`update_model_catalog_entity`/
  `verify_model_deployment` требуют **Org Admin**; `list_agent_profiles(org=71bfb26b…)`
  отработал → токен Admin этой org есть, создание сущностей возможно.
- **Риск:** `verify_model_deployment` делает реальный вызов провайдера; живой
  `list_provider_models` вернул «endpoint could not be reached» — значит verify
  нового deployment может не пройти (chat-endpoint может работать отдельно — не
  подтверждено без вызова).

**Блокер, который нельзя решить через MCP:** нет инструмента создания
**репозитория**. `ensure_system_for_repository` только регистрирует существующий.
«Выделенный benchmark-репозиторий» агентом не создаётся; нужен репозиторий от
владельца (UI/REST `POST /repos`) **или** явное указание существующего
не-production репозитория как benchmark (напр., `showcase-session-auth`, у которого
уже есть assignment, либо benchmark-ветка enterprise-git-platform).

**Вердикт CONDITIONAL GO:** техническое обеспечение token budget **возможно** через
выделенный benchmark-deployment (§11), но два условия не выполнены без
дополнительного действия: (1) нет benchmark-репозитория (MCP не создаёт репозитории);
(2) требуется создание benchmark deployment/profile/runtime/assignment (Admin есть) и
успешный Verify (зависит от доступности provider chat-endpoint). Пока (1) не решено —
**run не запускается** (блокер назван).



## 12. Benchmark environment setup + dispatch attempt (showcase-session-auth)

Owner: benchmark repo = `showcase-session-auth` (`d3b25498-a149-4f0c-a2bb-812f52cc2573`),
repo head `dae69aa461e1cd8c9ed1ea199c014219937d40b6`. Fixture: `src/auth/session.rs`
stub `is_valid(_expires,_now)->true`; REQ-AUTH-001 requires rejecting expired
sessions; independent oracle `.platform/verify.yaml`.

**Создано (org `71bfb26b…`, изолированно, существующие не менялись):**
- deployment `bench-calib-deepseek-v4-flash` (id `35d1dfe1…`, v2, enabled,
  provider `deepseek`, model `deepseek-v4.1-flash-1017`, `token_limit=1 000 000`,
  `token_window_seconds=3600`, `max_output_tokens=16000`, `output_cap=max_tokens`);
  **Verify пройден** (model_listed, streaming 10 chunks, tool_call), usage
  303 input + 37 output. Предупреждение verify: «режим квоты приблизительный;
  оценка input и поддержка output cap провайдером не подтверждены; размер
  перерасхода не гарантируется».
- profile `bench-calib-coding` (id `80588704…`, v1): image `mwa-loc`, ready,
  `max_attempts=1`, `deadline_seconds=1800`, `max_model_rounds=32`,
  `max_tool_calls=256`, `advisor_deployment=null` (advisor off — нет advisor-escape),
  caps `[mvp, managed-agent-execution]`.
- runtime `bench-calib-coding-runtime` (`61da5e21…`, v1): role coding, priority 200,
  deployment `bench-calib-deepseek-v4-flash`, profile v1, max_concurrency 1.
- assignment `bench-calib-allow-repository-showcase` (`d08eb04a…`, v1): scope repo
  `d3b25498…`, effect allow, enabled, profile v1.
- profile подтверждён в `list_agent_profiles` с runtime+assignment.

**Trigger:** операция `00e07bc5…` + task `e5a11858-4e37-42a7-be9d-051110db5664`
в showcase (Implement session expiry per REQ-AUTH-001).

**БЛОКЕР:** task остаётся `open`, run **не создан** (runs for task = 0; последний
managed run в showcase — 2026-12-04T16:14Z). Managed controller **не диспатчит**
(вероятно, не работает после рестарта сервера 2026-12-05T14:52Z). Согласно working
agreement, перезапуск общего runtime — за владельцем; агент его не перезапускает.
Пока контроллер не поднят — managed run выполнить нельзя (конкретный блокер).

**Историческое (реальная managed-эффективность на showcase, 30 runs):**
большинство — `failed`, причина `test_not_red`: «the evidence test <имя> was green
before the edit, not red» и «the write_test stage named no evidence test».
Journal failed-run показывает реальные правки (`src/lib.rs`, `Cargo.lock`) и
`cargo test --lib <имя>`. Т.е. managed coding harness требует **red-тест как
evidence** (prove_red), и агент его не обеспечивает (выбирает уже-зелёный/несуществующий
тест либо не называет). Есть также `completed_with_merge_request` и `waiting_human`
(риск). Классификация: COMPLETION_PROTOCOL / TASK_DEFINITION / HARNESS_LOOP;
уровень — PROBABLE (по summary+journal). Это прямая причина наблюдения владельца
«большинство managed-прогонов неуспешны».
