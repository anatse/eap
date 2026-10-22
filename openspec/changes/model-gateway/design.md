# Дизайн: Model Gateway и границы crate'ов

## Статус решений

Состав и четыре решения приняты пользователем 2026-10-15
([`architecture-v2` design.md, раздел 24.1](../architecture-v2/design.md)):

- токен сессии — существующий run grant (`auth::pat`, `agent_scope`, срок, отзыв);
- после cutover managed deployments держат ключи только в хранилище `platform`;
- в Ф0 из `metadata` выносится только ядро Model (admission, ledger);
- token-budget 2.4 уже выполнена (commit `7d91af0c7`, 2026-10-07): gateway убирает её промежуточный
  механизм в срезе S4. 5.1 и 5.2 доказываются сначала на текущем механизме в token-budget, затем
  повторяются на gateway в срезе S5 (повторное решение пользователя 2026-10-15).

Пять развилок GW-D1…GW-D5 решены пользователем 2026-10-15, все — по рекомендации:

- **GW-D1:** режим shadow/enforce — настройка deployment `gateway_mode` (по умолчанию `shadow`
  для существующих), видна на странице Models, обратима; режим закрепляется на run при создании.
- **GW-D2:** deployment указывается id в пути `/v1/deployments/{id}/chat/completions`; адрес
  для worker'а — его `model_url`, у advisor свой.
- **GW-D3:** deployment без настройки `output_cap_parameter` сохраняет `max_tokens`; явное
  значение всегда побеждает умолчание.
- **GW-D4:** в `ModelAdapter` добавляется метод сквозной передачи сырого тела (`stream_raw`);
  gateway — его первый production-вызывающий; типизированный `stream_chat` остаётся.
- **GW-D5:** проверки модели идут через gateway со служебной аутентификацией control plane →
  gateway.

Подробности и отвергнутые варианты — в конце документа.

## 1. Что есть сейчас

Проверено по `master` `38393b736`; ссылки — в [proposal.md](proposal.md).

- Worker: `admit` (`POST /repos/{repo}/agent-runs/{run}/model-requests/admit`, grant как basic
  auth) → вызов модели своим клиентом → `record_agent_run_usage` (MCP-инструмент). Отказы
  admission приходят JSON-телом с кодом (`token_request_exceeds_budget` 422,
  `deployment_circuit_open` 429, бюджетный отказ с `retry_at`), которое worker разбирает
  (`admission_refusal`, `worker.rs:938`).
- Ядро admission — репозитории `metadata`: `admit_deployment_usage_request`,
  `breaker_gate`, `release_breaker_probe`, `record_deployment_usage`,
  `deployment_usage_window` (`crates/metadata/src/agent_run.rs`); HTTP-слой и проверки лимитов
  — handler в `apps/server/src/agent_runs.rs:1210`. Ядро уже за trait'ами, поэтому его вынос —
  перенос и оформление, а не переписывание.
- Классификация исхода живёт в worker (`model_request_outcome`, `worker.rs:884`): HTTP 400,
  401, 403 — `permanent_failure`; прочие HTTP, таймаут, соединение — `transient_failure`;
  ledger принимает `success`, `transient_failure`, `permanent_failure`, `unknown`
  (`crates/metadata/src/agent_run.rs:799`).
- Ключ: сервер читает ключ только из хранилища `platform` (`provider_key`,
  `apps/server/src/model_catalog.rs`); controller получает его от платформы и пишет в run
  Secret (`lib.rs:1158`).

## 2. Контракт gateway

Gateway — отдельное приложение `apps/model-gateway` (axum), stateless, N реплик, общая БД
платформы. Он использует crate'ы `auth`, `metadata`, `secrets` и ядро Model-контекста.

**Вход.** OpenAI-compatible `POST …/chat/completions`. Аутентификация — run grant в
`Authorization: Bearer`. Deployment указывается в пути (GW-D2):
`/v1/deployments/{id}/chat/completions`, адрес для worker'а — его `model_url`.
`request_key` и `origin` берутся из заголовков (`X-Request-Key`, `X-Request-Origin`) с теми же
значениями, что сегодня шлёт worker.

**Поток вызова:**

```mermaid
sequenceDiagram
  participant W as worker
  participant G as model-gateway
  participant DB as Postgres (ledger, breaker)
  participant P as провайдер
  W->>G: POST chat/completions (grant, request_key, origin)
  G->>G: grant, run активен, deployment допустим (REQ-MGW-002)
  G->>DB: durable запись запроса + резерв, breaker_gate (REQ-MGW-004)
  alt отказ
    G-->>W: статус и код как у серверного admit
  else допущен
    G->>P: тело с лимитом под именем output_cap_parameter (REQ-MGW-006)
    P-->>G: SSE поток
    G-->>W: те же байты потоком (REQ-MGW-003)
    G->>DB: usage из SSE заменяет резерв, либо unknown (REQ-MGW-005)
  end
```

**Оценка input.** Gateway считает оценку той же функцией, что worker
(`request_measurements`, `worker.rs:1109`, эвристика длины JSON сообщений и tools, делённой на 4;
решение 2 `model-deployment-token-budget`). Функция переносится в crate ядра, чтобы worker и
gateway не разошлись.

**Исходы и отказы.** Таблица классификации — раздел 1. Недоступный провайдер, таймаут и обрыв
потока — `transient_failure` или `unknown` по REQ-MGW-005. Отказы admission возвращаются с теми
же статусом и кодом, чтобы `admission_refusal` worker'а работал без изменений.

**Usage из стрима.** Gateway не перекодирует события: байты идут клиенту сразу, а копия потока
разбирается декодером `ChatCompletionDecoder` (`crates/agent-controller/src/openai_stream.rs`,
общий с `model_verify`). Режим `ollama-json-content` и `tls_insecure` остаются в worker'е:
gateway не интерпретирует содержимое ответа.

**Ключи.** Gateway разрешает ключ через `SecretStore` по `credential_ref` deployment
(хранилище `platform`). Deployment без ключа допускается. Deployment с ключом вне платформы
после cutover не допускается; причина показывается на странице Models (REQ-MGW-007).

## 3. Переход: shadow → enforce → отзыв ключа

1. **Shadow.** Worker идёт через gateway (его `model_url` — адрес gateway, а `api_key` — run
   grant), но по-старому сам делает admit и report. Gateway пропускает поток, считает usage из
   SSE и сверяет с отчётом worker'а, в ledger не пишет.
2. **Enforce.** Admit и report выполняет gateway. Worker не вызывает ни то, ни другое.
3. **Отзыв ключа.** Controller перестаёт класть ключ провайдера в run Secret, endpoint выдачи
   ключа убирается (REQ-MGW-001).

Шаг 2 затрагивает работающие run'ы: режим закрепляется на run при создании (как версия
deployment), чтобы переключение не оставляло run на полпути (REQ-MGW-008). Режим — настройка deployment
`gateway_mode` (GW-D1): по умолчанию `shadow`, видна на странице Models, обратима; gateway
читает режим, закреплённый на run (аддитивное поле Agent Run), а не текущее значение
deployment.

## 4. Ядро Model-контекста (срез S3)

Выносится из `apps/server/src/agent_runs.rs` в новый crate: решение admission (лимиты, оценка,
breaker, ledger), запись usage, оценка input. Потребители: серверный admit (остаётся на время
смешанных версий), gateway, MCP-инструмент `record_agent_run_usage`, `model_verify`. Правило
ADR-V2-004 соблюдается: crate появляется вместе с двумя реальными потребителями и тестом
паритета решений сервера и gateway (REQ-MGW-004).

## 5. Срез S1: механика проверок

- `lint-deps`: таблица «crate → допустимые workspace-зависимости» (данные в репозитории),
  проверка по `cargo metadata` (как сейчас, `apps/xtask/src/main.rs:120`), текущие правила —
  строки таблицы; crate вне таблицы не ограничивается.
- `lint-spi`: разбор исходников (`syn`), а не поиск текстом: нужно отличать `impl` в
  `#[cfg(test)]` от production-реализации — тестовый double `ObservabilityAdapter`
  (`crates/adapter-contracts/src/observability.rs:148`) именно такой. Список исключений:
  `AgentHarnessAdapter` (Ф3), `ObservabilityAdapter` (Ф2).
- `GitProviderAdapter` удаляется (AV2-D3 = B); типы `ProviderRepository`, `ProviderChange`
  остаются, пока их использует `HarnessInvocation`.

## 6. Проверка

Каждая задача проходит red на настоящем артефакте. Для gateway — настоящие HTTP-вызовы к
stub-провайдеру, который записывает запросы и ведёт сценарий (пауза в стриме, обрыв, отсутствие
usage, требование ключа); настоящая БД; барьер для конкурентных исполнителей. Главные red:

- буферизующий gateway: первый фрагмент приходит после конца ответа провайдера
  (spike 2.2 показал, что такой замер различает варианты);
- отключённый резерв: два исполнителя вместе превышают остаток;
- отключённая проверка grant: просроченный grant доходит до провайдера;
- Job без ключа выполняет run через gateway, обход получает отказ провайдера.

**Известное ограничение.** Для endpoint'ов без аутентификации (Ollama стенда принимает запрос
без ключа) отзыв ключа ничего не запрещает; обход закрывает только NetworkPolicy, которую
стенд не применяет (G4, `openspec/project.md`). Срез S4 доказывает это условие на кластере с
CNI, применяющим политики; на стенде оно честно помечается как недоказанное.

## Решения по развилкам (приняты 2026-10-15)

**GW-D1. Как задаётся режим shadow/enforce. Принято: A.**
- A: явная настройка deployment `gateway_mode: shadow | enforce` (по умолчанию shadow для
  существующих), видна на странице Models, обратима; режим закрепляется на run при создании.
  **Рекомендация:** это настройка, а не код; видна и обратима; режим не прячется.
- B: автоопределение по ledger: если worker уже допустил этот `request_key`, gateway не
  повторяет. Меньше настроек, но расхождение usage между worker'ом и gateway даёт конфликт
  идемпотентного отчёта и может уронить run в shadow.

**GW-D2. Как указывается deployment вызова (основной и advisor). Принято: B.**
- A: заголовок `X-Platform-Deployment`.
- B: id в пути `/v1/deployments/{id}/chat/completions`; адрес для worker'а — это его
  `model_url`, у advisor свой. **Рекомендация:** worker уже держит отдельные URL и ключ для
  advisor, поэтому путь ложится без изменения клиента; маршрут и логи читаются.

**GW-D3. Умолчание `output_cap_parameter` для deployment без настройки. Принято: A.**
- A: отсутствие настройки означает `max_tokens` (совместимо с версиями до появления поля).
  **Рекомендация:** прежнее поведение сохраняется, а правило «настройки, а не код» выполнено
  тем, что явное значение всегда побеждает умолчание.
- B: настройка обязательна при включённой квоте; для существующих deployments с квотой
  значение записывается отдельной миграцией каталога.

**GW-D4. Как gateway вызывает провайдера. Принято: A.**
- A: в `ModelAdapter` добавляется метод сквозной передачи сырого тела (`stream_raw`), gateway
  — его первый production-вызывающий; типизированный `stream_chat` остаётся.
  **Рекомендация:** сохраняет поля запроса без потерь и выполняет ADR-V2-004.
- B: gateway использует собственный тонкий HTTP-клиент; `ModelAdapter` остаётся без
  вызывающих (нарушает ADR-V2-004).
- C: сквозная передача через типизированный `ModelRequest`: теряет неизвестные поля тела.

**GW-D5. Как проверка модели попадает к провайдеру. Принято: A.**
- A: через gateway, с внутренним учётом control plane (служебная аутентификация
  control plane → gateway). **Рекомендация:** иначе у сервера остаются ключи и выход к
  провайдеру, что противоречит ADR-V2-003.
- B: проверка остаётся в control plane: ключ и выход к провайдеру остаются у сервера.

## Решения по 3.1 (приняты пользователем 2026-10-16)

- **F1 = B.** В 3.1 в crate `crates/model-core` выносятся логика решения admission (проверка «резерв больше всего лимита», breaker, атомарный резерв через существующий трейт, расчёт времени повтора, статусы и коды отказов) и оценка input. SQL ledger и breaker остаётся в `metadata/src/agent_run.rs` и переезжает отдельной следующей задачей. Это сужает формулировку задачи 3.1 («ядро admission, ledger и оценки input»): ledger-часть не входит в 3.1, и на время `model-core` зависит от `metadata`.
- **F2 = A.** Оценка input (`request_measurements`) живёт в `model-core`; `worker.rs` вызывает её вместо собственной копии (правка одной функции в горячей зоне). Оценка не требует БД, поэтому она доступна без feature `admission`, и `agent-worker` не тянет `metadata`.
- **F3.** Серверный хендлер admit — тонкая обёртка над `model_core::admit`; в `model-gateway` есть модуль `admission` с тем же вызовом, но к хендлеру вызова он подключается только в 3.2. Паритет доказывается тестом сервера: те же входные данные на одной БД через REST сервера и через функцию gateway.
- **F4.** Имя `model-core`; правило `lint-deps`: не зависит от `server`, `agent-controller`, `agentgw`, `model-gateway`.

## Решения по 3.6 (приняты пользователем 2026-10-16)

- **G1.** Ledger и breaker выносятся в `crates/model-core` как трейт `ModelLedger` с реализацией `PostgresModelLedger`; методы уходят из `AgentRunRepository`. Вызывающие получают ledger отдельным объектом: `AppState.model_ledger` у сервера и `AgentGateway::with_model_ledger` у шлюза агентов (builder, а не новый позиционный аргумент `AgentGateway::new`, чтобы не конфликтовать с чужими правками конструктора). Шлюз без ledger отказывает в `record_agent_run_usage`; ledger получает только шлюз `/mcp`, шлюз консьюмера `verify-trigger` его не использует и не получает.
- **G2.** `model-core` зависит от платформенных crate'ов только от `common` (`lint-deps`, `only: [common]`). Проверку «run, его владелец и deployment принадлежат друг другу» он делает собственным чтением таблицы `agent_run` (колонки `id`, `repo_id`, `subject`, `status`, оба deployment id) — это явная связь с чужой таблицей. Паузу breaker он пишет в `model_deployment_pause` собственным SQL. Тесты создают run через `metadata` как dev-зависимость (dev-рёбра `lint-deps` не считает).
- **G3.** Перенос выполнен одним MR: половинчатого состояния без дублирования нет. Методы в старом трейте не оставлены.
- **G4.** Вне 3.6: сырой SQL по таблицам ledger в `apps/server` (`managed_job_intents.rs`, `model_catalog.rs`) — запросы диспетчера и страницы Models, не API ledger; дубль upsert паузы в `managed_job_intents.rs`.

