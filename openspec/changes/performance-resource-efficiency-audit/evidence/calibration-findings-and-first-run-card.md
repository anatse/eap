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

**Наблюдение.** `list_model_catalog({organization_id: "<system_id 0411f04d>"})`
возвращает **0 entities без ошибки**. `list_model_catalog({organization_id:
"<repo_id b55623ed>"})` → **«not authorized to administer this organization»**.
`list_agent_profiles({organization_id: "<repo_id>"})` → та же ошибка авторизации.

**Evidence.**
- `0411f04d-b91e-424a-96b5-e390ba24dcee` — это **system_id** (из `list_capabilities`),
  не organization_id; переданный как org, он молча даёт пустой список.
- Реальный org-скоуп (repo_id `b55623ed-…`) отвечает отказом авторизации:
  агентский токен **не администратор организации** и не может читать каталог.
- Владелец подтверждает, что модели подключены; исторический managed run
  `ab9e762d` исполнялся на `deepseek-v4.1-flash-1017` с профилем
  `openai-compatible-explore-worker` — значит deployment/profile **существуют**.

**Влияние на агента:** нельзя перечислить deployments/profiles/runtime через MCP;
нельзя прочитать лимиты/тариф deployment.
**Влияние на владельца:** неверный вывод «моделей нет» → риск ненужной повторной
регистрации (владелец запретил). Нужна авторизация на чтение или передача данных.
**Доказательность:** CONFIRMED (по ответам инструментов) — «каталог пуст» **ложно**;
«модели подключены» подтверждается владельцем и историческим run.
**Возможные причины:** (a) scope-ловушка system_id vs organization_id; (b) у
агентского токена нет admin-права на чтение каталога; (c) возможно, org-скоуп
определяется иначе (не repo_id) — требует уточнения владельцем.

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

## 2. Существующий deployment — резолюция (Existing Deployment Resolution)

Не регистрировать новый provider; не создавать `calib-coding`; credentials и
конфигурацию моделей не менять. Model catalog чтение через MCP недоступно
(F1: авторизация). Подготовлен **один конкретный запрос владельцу** (§3).

Из исторического run `ab9e762d` известно (без новых запросов): модель
`deepseek-v4.1-flash-1017`, профиль `openai-compatible-explore-worker`
(роль explore). Для **Coding** нужен профиль роли `coding` и его runtime
assignment на репозиторий — эти данные требуются от владельца.

## 3. Один запрос владельцу: недостающие сведения

Пожалуйста, предоставьте (или выдайте агенту read-право на каталог
организации, без admin):

1. **Organization_id**, к которому относится репозиторий `enterprise-git-platform`
   (подтвердить, что это не `b55623ed…` и не system `0411f04d…`), и подтверждение,
   что агентский токен не имеет admin-права на чтение каталога.
2. **Deployment** для `deepseek-v4.1-flash-1017`: identifier, provider slug,
   `model_id`, `max_output_tokens`, включён ли (`enabled`), `gateway_mode`,
   token budget и **схема тарификации** (цена за input/output токены).
3. **Managed Coding profile**: identifier, version, capabilities (`coding`),
   image digest, `ready`; и **Runtime** (роль `coding`) + **Assignment** на
   репозиторий `enterprise-git-platform`.
4. Подтверждение, что worker image/SA/сеть для этого профиля готовы (оператор).

Если выдача read-права предпочтительнее — владелец может выдать агенту
**read-only** доступ к каталогу организации (без admin, без секретов), и я
прочитаю §3.2–3.3 сам.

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

Ограничения deployment (max_output_tokens/budget/tarif) недоступны через MCP
(F1). Наблюдение исторического managed run `ab9e762d`: input 5352 / output 326
(explore, 10 с). Для coding-задачи контекст больше.

Не применять отклонённый общий лимит 6000/4000. **Требуется от владельца** (§3.2):
`max_output_tokens` deployment, token budget и схема тарификации. После получения —
рассчитать: max input/output на run, стоимость одного run, денежный потолок.

**Пока данных нет — запуск не проводить** (HOLD). Если платформа не обеспечивает
денежный stop-loss технически (у deployment есть token budget и
`provider_circuit_breaker`, но отдельного денежного стопа нет) — безопасное
ограничение: deployment token budget как жёсткий технический предел + owner
monitoring; **остаточный риск** — тариф может отличаться от ожидаемого, и token
budget ≠ денежный потолок. Это надо назвать явно.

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
| Модель | `deepseek-v4.1-flash-1017` (существующий deployment; identifier — от владельца §3.2) |
| Agent profile | Coding-профиль существующего deployment (identifier — от владельца §3.3) |
| Task | фикс red-теста `task_line::every_real_line_with_a_dependency_clause_yields_dependencies` |
| Acceptance | `cargo test -p spec --test task_line` FAIL→PASS; тест неизменен |
| Context policy | штатный Context Fabric, без ручного обогащения |
| model calls | ≤ 30 |
| tool calls | ≤ 80 |
| timeout | ≤ 30 мин |
| retries | 0 |
| token limits | от deployment (нужны данные §3.2); не 6000/4000 |
| денежный потолок | по тарифу §3.2; технически — deployment token budget + owner monitoring (остаточный риск назван) |
| evidence | capture-during-run: run/journal/checkpoints/acceptance |
| изоляция | изолированный клон; production не менять |
| stop-loss | остановка при любом лимите; сохранить partial evidence |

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
