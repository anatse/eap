# Managed Calibration Preparation (P0.3a → calibration)

Основание: Owner Decision (P0.3a ACCEPTED; Managed Calibration Preparation GO;
Model Deployment Registration — Owner Action; One Diagnostic Managed Run — HOLD до
утверждения параметров). Base: master `1c0203f1` (merge of P0.1–P0.3a).

## 1. Статус MR

- MR `920c7d2f-79ed-4906-ab90-18d04e512eb7`: **merged** владельцем
  (`merge_commit_oid = 1c0203f14e8edb3ae1f4cf6c44dcf5cc14aea9e0`,
  merged_at 2026-12-05T17:00:42Z), target `master`.
- Write trace согласован (task done, Agent Run created — см. §7).
- Изменения MR не правятся задним числом; дальнейшая работа — на ветке
  `p0-3a-calibration-prep` от `origin/master`.

## 2. Целевой поиск исторических managed runs

Факты (read-only, MCP):
- `list_agent_runs(repo_id, limit=200)` — единый доступный инструмент; **limit
  упирается в потолок 200**, параметр `offset` игнорируется (возвращается та же
  первая страница). `limit=500` также возвращает 200.
- В окне 200: **ровно 1 managed run** (`ab9e762d…`, 2026-12-02, у края окна).
- В первых 50 записях managed run'ов нет (окно упорядочено по убыванию recency).
- Скан других репозиториев (shop, e2e) — managed runs не найдены.

Наблюдённая нестабильность доступа (важно для диагностики):
- В один момент `get_agent_run`/`get_agent_run_journal` для `ab9e762d` вернули
  **OK** (journal: 5 записей), через несколько минут — **404 «agent run …»**,
  затем запись **пропала из списка 200**. Внешние runs (`c13c8288`, `5b29d734`)
  оставались доступны (`get_agent_run` OK), у них journal = 0 записей.

Интерпретация (PROBABLE, не CONFIRMED): доступ к историческим managed runs
ограничен **скользящим окном 200 последних записей** (новые записи вытесняют
старые) и/или ретенцией; отдельно наблюдались транзиентные 404. Точную причину
без server-side доступа не установить.

Вывод: **исторические managed runs за пределами окна 200 недоступны через
доступный MCP-tool.** Единственный доступный managed run — таймаут-крайний, его
данные нестабильны. Следствие: диагностический run должен **захватывать evidence
во время исполнения**, а не полагаться на post-hoc retrieval (см. §6). Это не
блокирует подготовку эксперимента.

## 3. Инструкция владельцу: регистрация model deployment (Owner Action)

Регистрация выполняется владельцем в UI или REST; агент не регистрирует и не
меняет настройки. Ключи — только через секретное поле UI / secret store, **не в
чат, Git, evidence или журналы**. Managed worker получает конфигурацию запуска;
image/SA/сеть/секреты готовит оператор кластера.

UI: `/orgs/<org-id>/models` («Models and providers»), под Admin организации.
Экран аудируется; сохранение выпускает новую версию конфигурации.

1. **Provider** (блок Providers → Add): Identifier (slug, напр. `openai-api`),
   Name, Base URL (OpenAI-compatible, напр. `https://api.openai.com/v1`);
   API key — в секретное поле (обратно не читается). Для внешнего URL UI
   требует подтверждения; убедиться, что отправка кода внешнему провайдеру
   разрешена. Альтернатива — внутренний OpenAI-compatible gateway
   (litellm/vLLM/Ollama) с DNS из Pod.
2. **Deployment** (Model deployments → Add): Identifier (напр. `calib-coding`),
   Provider (slug выше), Model ID (точное имя у провайдера), Compatibility
   profile (напр. `openai-chat-completions-v1`), Capabilities (`tool_calling`,
   `streaming` — только если реально поддержаны), Max concurrency `1`,
   опционально Skills. Оставить **выключенным**, сохранить, нажать **Verify**
   (проверяет фактический вызов и формат tool calls; `/v1/models` недостаточно).
   Только после успешной проверки — включить (`enabled`).
3. **Model profile** (`/orgs/<org-id>/models` → Worker profiles → Add):
   Identifier (напр. `coding-worker`), Capabilities (`coding`, плюс нужные),
   Allowed tools (пусто = все доступные worker'у), Image (зарегистрированный
   образ каталога с нужным стеком), Runtime-связка ниже. `Ready` — после проверки.
4. **Runtime** (роль `coding`): связывает версию профиля, роль, **deployment**,
   priority, max_concurrency, allowed_networks (`platform-api`, `model-endpoint`).
5. **Availability (Assignment)** → Add: профиль + версия + конкретный
   **repository** (enterprise-git-platform), не вся организация.
6. **Проверка доступности**: `POST /model-catalog/{id}/verify` (и
   `verify-coding`); `GET /model-catalog/{id}/budget` — бюджет; строка Deployment
   должна быть enabled, профиль ready, Runtime роль `coding`, Assignment на репо.
7. **Проверка usage reporting**: при калибровочном run ожидать заполнение
   `input_tokens`/`output_tokens` на терминальном переходе (REQ-AOBS-003);
   journal — записи раундов (REQ-ARJ-002). Если пусто — см. §6/§8.
8. **Ограничения бюджета**: у deployment есть `max_output_tokens` и
   `provider_circuit_breaker` (failure_threshold 1..100, окно); общий token
   budget администрируется каталогом. Денежный потолок задаётся владельцем
   отдельно (см. §7).

REST: `POST /orgs/{org_id}/model-catalog` с `{kind, slug, body}`; новая версия —
`PUT /model-catalog/{id}`; verify — `POST /model-catalog/{id}/verify`; секреты —
`/orgs/{org_id}/model-catalog-secrets/...`.

Рекомендация модели: **модель достаточной инженерной способности** (coding-capable,
надёжный tool-calling), из доступных владельцу провайдеров; стоимость на этом
этапе не оптимизировать до подтверждения работоспособности harness.

## 4. Диагностический Coding fixture (D2)

- Repository: `enterprise-git-platform`, изолированный клон, commit `7610c7238`.
- Постановка: исправить извлечение зависимости из реальной строки `tasks.md`
  change `propose-onto-existing-branch`.
- **Воспроизводимый red на исходном SHA:** тест
  `crates/spec/tests/task_line.rs::every_real_line_with_a_dependency_clause_yields_dependencies`
  **падает на чистом `7610c7238`** (подтверждено в отдельной worktree без изменений).
- Независимый acceptance: `cargo test -p spec --test task_line` зелёный
  (исходно 1 failed). Проверка отличает исходное от требуемого.
- Scope: `crates/spec`, один файл. Build/test доступны (cargo 1.100.1/rustc 1.100.1).
- Context pack **не содержит готового решения** (red-тест — мишень, не ответ).
- Пригодность для managed: ограниченный scope, конкретная постановка,
  независимая проверка — подходит. Если managed-агенту задача окажется
  чрезмерной — заменить на более простой Coding fixture с теми же гарантиями
  (red до / green после, независимая проверка).
- D3 не запускать.

## 5. План запуска (один диагностический run, HOLD до Owner GO)

1. Владелец регистрирует Provider+Deployment+Profile+Runtime+Assignment (§3),
   Verify проходит, deployment enabled.
2. Владелец утверждает параметры run (§7) и денежный потолок.
3. Создать fixture-клон на `7610c7238`; задача D2; task/run с write trace.
4. Запустить один managed run; **не** auto-retry сверх бюджета; захватывать
   evidence во время run (§6).
5. По завершении: независимая приёмка (`cargo test --test task_line`), разбор
   журнала, классификация исхода (Engineering PASS/FAIL/INCONCLUSIVE;
   Diagnostic PASS/FAIL/INCONCLUSIVE).
6. Сравнить с эквивалентным external run (если доступен) с поправкой на
   различия окружений.

## 6. Diagnostic Evidence Contract (проверяемый)

Захватывать во время и после run (не полагаться только на post-hoc retrieval,
учитывая наблюдаемую нестабильность §2):

1. Исходная постановка задачи (task definition, change, scope).
2. Фактически переданный модели context pack (manifest hash) и последующие
   изменения контекста (trimming/compaction — из журнала).
3. Model deployment и параметры (model_id, provider, max_output_tokens, режим).
4. Lifecycle и инженерные стадии (created→running→…→terminal; стадии).
5. Model calls (кол-во, usage).
6. Tool calls (аргументы, результат/ошибка, длительность — REQ-ARJ-002).
7. Tool outcomes.
8. Build/test результаты (команды, exit, длительность).
9. Usage и стоимость, где поддерживаются (input/output tokens, reported_cost).
10. Checkpoints, если создаются.
11. Причина завершения (outcome, summary, failure).
12. Независимый acceptance outcome.

Ограничения: журналы доступны при `journal_enabled=true`; для managed worker
они пишутся (подтверждено: единственный managed run имел 5 записей journal).
Секреты и конфиденциальные данные в evidence не сохранять. Внутренние
рассуждения модели не требуются — достаточно проверяемого журнала решений и
наблюдаемых действий.

**G7 (уточнение):** недоступность журнала исторического managed run — не
установленный 404-из-за-ретенции; наблюдался **транзиентный 404 и выпадение из
окна 200**. Причина не подтверждена (scope/retention/API-флап). Для будущего run
evidence захватывается в процессе, что снимает зависимость от post-hoc retrieval.
Не объявлять диагностику успешной, если причина неуспеха остаётся необъяснимой.

## 7. Предлагаемые ограничения калибровочного run (на утверждение владельца)

| Параметр | Предложение |
|---|---|
| model deployment | `calib-coding` (регистрирует владелец) |
| agent profile | `coding-worker` (роль `coding`) |
| task | D2: фикс `task_line` red-теста |
| repository / baseline SHA | enterprise-git-platform / `7610c7238` (изолированный клон) |
| development context | change `performance-resource-efficiency-audit`, scope = репозиторий |
| image digest | зарегистрированный coding-образ каталога (владелец) |
| tools | стандартный MCP-набор coding-роли |
| context window | по deployment (задать явно) |
| input/output token limits | по deployment `max_output_tokens`; input — по каталогу |
| model calls | ≤ 30 |
| tool calls | ≤ 80 |
| timeout | ≤ 30 мин wall |
| retry policy | без авто-retry сверх 1 попытки (или 0) |
| денежный потолок | по фактическому тарифу владельца (не выдумывать) |
| stop-loss | остановка при достижении любого лимита; сохранить partial evidence |

Проверка технической обеспеченности: token budget/deployment limits/circuit
breaker обеспечены каталогом (`model-catalog`, `budget`, `provider_circuit_breaker`);
timeout — deadline профиля/Job; retry — политика controller. Денежный потолок
технически не enforced платформой отдельно — только через deployment token
budget + owner monitoring; это ограничение надо назвать явно (декларативный
потолок ≠ технически обеспеченный).

## 8. Оставшиеся реальные блокеры

1. **Model deployment отсутствует** (каталог 0 entities) — Owner Action готовности (§3).
2. **Managed run forensics нестабильна** (окно 200 + транзиентные 404) — снимается
   захватом evidence во время run (§6); G7 остаётся открытым для истории.
3. **Денежный потолок** технически не enforced платформой — нужен owner
   monitoring + deployment token budget.
4. **Kubernetes/cgroups метрики** (G6) по-прежнему BLOCKED без read-only доступа;
   функциональную калибровку не блокирует; CPU/memory/CFS/cold-start остаются
   INCONCLUSIVE.
5. **D2 пригодность** для конкретной модели — проверить на калибровочном run;
   при чрезмерности заменить на более простой fixture.

## 9. Lifecycle finding (owner decision §4)

Наблюдение: 143 записи `abandoned_created` — созданные, но никогда не начатые
runs (opencode, agent-токен), закрытые sweep'ом с отзывом grant. Не считать
неудачными исполнениями агентов.

Проверка контракта (в базовом checkout `7610c7238`, capability `agent-run-liveness`,
REQ-SCR-001/002): брошенный run в `created` (>24 ч) идущим не считается, **сам
платформой не закрывается**, остаётся в базе без изменений.

**Расхождение:** живая платформа (build `acf2c34d`, новее базы) **закрывает**
брошенные runs sweep'ом (`outcome=abandoned_created`, grant отозван). Sweep —
более новая логика, чем `agent-run-liveness` в базе. Вывод: sweep — ожидаемое
поведение **текущей** платформы (по более новому change), но не по спеке базы.

Ответы по контракту (в пределах доступного):
- External harness **должен** переводить run `created`→`running` при старте; если
  не перевёл — run остаётся `created` и впоследствии съедается sweep'ом.
- Завершать Agent Run обязан исполнитель (worker/harness) терминальным
  переходом; брошенные `created` закрывает sweep.
- `task done` при отдельном `created` run **допустимо**: задача завершается
  другим путём/run'ом; `created` — остаточная запись атрибуции (write trace).
- Наблюдение о **возможном смешении write-trace records и фактических Agent
  Runs** зарегистрировано; нормативным нарушением в рамках базы не подтверждено
  (sweep — новее базы). Реализацию не менять.
