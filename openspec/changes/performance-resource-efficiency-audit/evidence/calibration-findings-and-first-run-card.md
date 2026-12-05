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

### F1 — расхождение между подключёнными моделями и результатом model catalog

**Наблюдение (владелец: модели подключены, осн. `deepseek-v4.1-flash-1017`; роли
explore/propose/coding «Работает»).** UI org «Unclaimed»: coding → `ab-flash-compiled`
+ `ab-advisor-off`; модели `deepseek-v4-flash`/`deepseek-v4-pro`; provider DeepSeek.
Деплой `deepseek-v4-flash`: режим `enforce`, лимит ответа `max_tokens`, tool skills
on, без истории, **токеновый бюджет выключен**.

Поведение MCP (evidence):
- `list_model_catalog({organization_id:"0411f04d…"})` → **0 entities** (даже
  include_deleted); `list_provider_models({organization_id:"0411f04d…", "deepseek"})`
  → «provider was not found in this org»; `list_agent_profiles({organization_id:
  "0411f04d…"})` → 0.
- `list_model_catalog({organization_id:"<repo_id b55623ed>"})` → «not authorized to
  administer this organization» (repo_id — не org id).
- `list_repositories` отдаёт только `{id, path}`; `ensure_system_for_repository` →
  `system_id=0411f04d`, `system_slug=enterprise_git_platform_system`, `created=false`;
  org UUID «Unclaimed» MCP-инструментами не раскрывается.

**Причина (CONFIRMED):** `0411f04d` — org самого **System** (OpenSpec-метка), она
пуста; модели живут в организации **«Unclaimed»**. Запрос каталога был сделан по
системной орг → пусто. Это **не** отсутствие моделей и **не** нехватка админ-прав
для просмотра: просмотр не требует Admin (владелец); Admin нужен только на
конфигурацию провайдеров (не требуется здесь). Разрыв — в **скоупе org**
(сессионный токен запрашивает системную орг, а не org репозитория).

**Важно для калибровки:** чтение каталога **не требуется**. Платформа сама
разрешает рабочий coding-deployment/profile при диспетчеризации (роль coding
«Работает»). Админ/регистрация/изменение конфигурации провайдеров не запрашиваются.

**Влияние на агента/владельца:** ранее ошибочный вывод «каталог пуст» отозван;
риск ненужной регистрации снят. Для запуска достаточно рабочей роли coding.
**Доказательность:** CONFIRMED по ответам инструментов и UI.
**Причины (уточнить при желании):** (a) сессионный токен скоуплен в системную орг;
(b) UUID «Unclaimed» не выводится MCP; лечится не админом, а скоупом/идентичностью,
и для калибровки не блокирует.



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

Org id организации **«Unclaimed» = `71bfb26b-71d2-48c4-aa13-3eba67e0517c`**
(получен от владельца). С ним `list_model_catalog` возвращает **45 сущностей**
без admin — просмотр моделей admin не требует (подтверждено). Прежний вывод
«каталог пуст» был ошибкой: запрос шёл по org System (`0411f04d…`), которая пуста.

Фактические данные (read-only, org `71bfb26b…`):

**Deployments для `deepseek-v4.1-flash-1017`** (provider `deepseek`,
`https://ai.starimg.ru/v1`, external):
- `ab-flash-compiled` v17 — `enforce`, `max_output_tokens: null`,
  `token_limit: null`, `max_concurrency:1`, `context_mode: compiled`,
  `output_cap_parameter: max_tokens`;
- `deepseek-v4-flash` v11 — `enforce`, `max_output_tokens: null`,
  `token_limit: null`, `max_concurrency:3`, `input_budget: null`;
- `ab-flash-legacy` v7 — `enforce`, `max_output_tokens: null`, `context_mode: legacy`.
- Прочие: `mcs-4-2-deepseek-v4-flash` (v2, `deepseek-v4-flash`), `deepseek-v4-pro`
  (shadow, `deepseek-v4-pro-0813`), `qwen-coder` (disabled).

**Coding-профили** (все `ready:true`, образы `mwa-*`):
- `ab-coding-compiled` v5 — image `mwa-loc`, `deadline_seconds 1800`,
  `max_model_rounds 32`, `max_tool_calls 256`, `max_attempts 3`,
  `advisor_deployment: deepseek-v4-pro`;
- `openai-compatible-coding-worker` v73 — image `mwa-bea9549cf`, те же лимиты,
  `advisor_deployment: deepseek-v4-pro`;
- `ab-advisor-off` v2 — image `mwa-loc`, `max_model_rounds 48`,
  `max_tool_calls 384`, `advisor_deployment: null`.

**Runtimes (role coding, enabled):** `ab-coding-compiled-runtime` v17
(`ab-flash-compiled`, profile `ab-coding-compiled` v3 — **version mismatch** с v5),
`openai-compatible-coding-worker-coding-qwen-coder` v51 (`deepseek-v4-flash`,
profile `openai-compatible-coding-worker` v73), `ab-coding-legacy-runtime`,
`ab-advisor-off-runtime`, `ab-advisor-on-runtime`.

**Assignment (единственный, kind=assignment):** profile
`openai-compatible-coding-worker` v73, `effect:allow`, scope = **repository
`d3b25498-a149-4f0c-a2bb-812f52cc2573`** — это **НЕ** `enterprise-git-platform`
(`b55623ed…`). У нашего репозитория назначения coding-профиля в каталоге нет.

Выводы:
1. Модель/deployment есть; читаются без admin (org `71bfb26b…`).
2. **Денежный/токенный бюджет не задан** (`token_limit: null`, `max_output_tokens:
   null`) — технического token/money stop-loss у deployment нет.
3. Реальные встроенные лимиты профиля: `deadline_seconds 1800` (30 мин),
   `max_model_rounds 32–48`, `max_tool_calls 256–384`, `max_attempts 3`.
4. **Assignment есть только для repo `d3b25498…`**, не для `enterprise-git-platform`;
   без назначения managed-dispatch не подберёт coding-профиль для нашего репо.

### Что нужно от владельца (без админа, без изменения конфигурации)
1. Тариф `deepseek` (цена input/output) — для денежного потолка.
2. Либо подтвердить запуск на **repo `d3b25498…`** (где assignment есть), либо
   разрешить назначить coding-профиль на `enterprise-git-platform` (это изменение
   конфигурации — вне текущего HOLD; решение владельца).
3. Согласовать: применять ли существующие лимиты профиля (30 мин, 32 раунда,
   256 tool calls, 3 attempts) как реальный бюджет run — вместо декларативных
   30/80/0, которые существующим профилем **не обеспечиваются** без изменения конфигурации.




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

### Критическая зависимость: assignment
Единственный assignment в каталоге — для **repo `d3b25498-a149-4f0c-a2bb-812f52cc2573`**
(profile `openai-compatible-coding-worker` v73). У `enterprise-git-platform`
(`b55623ed…`) назначения **нет** → managed-dispatch не подберёт coding-профиль.
Варианты (решение владельца): (a) запустить диагностический run на repo
`d3b25498…`; (b) разрешить назначить профиль на `enterprise-git-platform`
(изменение конфигурации — вне HOLD); (c) указать другой repo с назначением.


## 9. Оценка результата (принято)

Раздельно: **Engineering Outcome** PASS/FAIL/INCONCLUSIVE и **Diagnostic Outcome**
PASS/FAIL/INCONCLUSIVE. При неуспехе: последнее успешное действие; первое
подтверждённое отклонение; непосредственная причина завершения; возможная
первопричина; уровень доказательности; минимальный следующий эксперимент. Бюджет
не увеличивать автоматически; модель не менять после первой неудачи без анализа;
к D3 автоматически не переходить.

## 10. Оставшиеся блокеры

1. **F1 авторизация/scope** — нужен §3 (org id + read-право или данные deployment/profile).
2. **Token limits и тариф** deployment — от владельца §3.2 (для денежного потолка).
3. **Coding-профиль + Runtime Assignment** на репозиторий — от владельца §3.3.
4. F2/F3 — ограничения MCP-инструментов; для будущего run снимаются capture-during-run.
5. G6 (K8s/cgroups) BLOCKED — функциональный запуск не блокирует; CPU/memory/CFS/
   cold-start остаются INCONCLUSIVE.
