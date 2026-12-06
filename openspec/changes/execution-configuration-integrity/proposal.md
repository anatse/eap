# Execution Configuration Integrity — согласованная конфигурация не подменяется

## Why

Диагностика run `2df0fb10` показала F9b: задача запускалась не в той
конфигурации, которая была согласована. Вместо benchmark-профиля и
deployment с явным `token_limit` managed dispatch взял существующий профиль
v73, `deepseek-v4-flash` с `token_limit: null` и advisor ON. Причины лежат в
двух местах:

- pinned-задача ограничивает каталог только профилем
  (`product-process-profile:<id>@<version>`,
  `apps/agent-controller/src/lib.rs:1770,1785`), но не deployment; controller
  мог отправлять задачу из bootstrap/last-good снапшота, где согласованных
  сущностей ещё нет (`apps/agent-controller/src/catalog_sync.rs`).
- retry и recovery заново разрешают deployment через текущий runtime
  assignment (`persisted_profile_selection`,
  `apps/agent-controller/src/lib.rs:3197`), хотя durable intent хранит только
  profile id/version и deployment id. Смена assignment между попытками молча
  меняет модель и квоту.

Сейчас нет preflight, который до первого платного model call сравнивает
эффективную конфигурацию с согласованной и блокирует dispatch с понятной
причиной. Автоматический runtime resolution для обычных задач при этом должен
сохраниться.

## What changes

Новая capability `execution-configuration-integrity`. Owner Design Review
принял D1–D3:

- **D1.** Sibling-тег `product-process-deployment:<id>@<version>` расширяет
  существующий пин профиля; это утверждённое требование к исполнению, но не
  самостоятельный источник authorization. Проверяются ID/version, scope и
  полномочия, совместимость с профилем; конфликтующие и неоднозначные pins
  отклоняются, несанкционированное изменение pin запрещено, fallback на
  другую версию закреплённого компонента запрещён.
- **D2.** Три режима: Auto Resolution (оба компонента выбираются policy),
  Partial Pin (закреплён профиль, deployment разрешается существующим
  resolver) и Full Pin (закреплены оба; benchmark-runs используют Full Pin).
  После создания durable intent фактически разрешённая конфигурация
  сохраняется в любом режиме и не подменяется между dispatch, worker
  startup, retry, recovery и continuation. Partial Pin не ослабляет
  бюджетные, security и engineering constraints.
- **D3.** Deployment pin ставит seed/adoption или уполномоченный оператор;
  controller не выставляет и не изменяет pin, а разрешает конфигурацию,
  выполняет preflight, проверяет соответствие, сохраняет фактический выбор и
  диагностирует блокировку. Агент не может снять ограничение владельца или
  расширить свои полномочия.

Dispatch pinned-задачи MUST исполняться только из авторитетно
подтверждённого каталога и только с закреплёнными компонентами; проверяются
актуальность/ETag, точное совпадение ID/version, доступность deployment,
отзыв полномочий, рассинхронизация нескольких controller, гонка
preflight→dispatch и изменение конфигурации до первого model call. При
невозможности подтвердить конфигурацию — fail-closed, без fallback. Второй
механизм синхронизации каталога и рестарт controller как штатное средство не
вводятся.

Закрепление сохраняется на retry, checkpoint resume, recovery и основу
будущего continuation (S2): конфигурация берётся из durable записи, заново
проверяются полномочия, доступность deployment, security policies, остаток
бюджета, attempts и совместимость checkpoint; used budget не сбрасывается,
отозванные полномочия не восстанавливаются.

**Не входит:** новый резолвер runtime; новая система бюджета; Agent Autonomy
Policy; Human Approval Continuation (S2); гарантия точного денежного бюджета
(квота остаётся приблизительной, REQ-AOBS-005); повышение `max_attempts` или
ослабление лимитов; дополнительные комбинации pin сверх D2.

## Impact

- Capability: новая `execution-configuration-integrity`; использует
  `managed-agent-operability` (диагностика старта), `agent-autonomy-policy`
  (design §5), `model-deployment-token-budget` (token quota/usage),
  `long-run-grant-and-advisor-reachability` (advisor), `agent-work-continuity`
  (resume/recovery).
- Код: `apps/agent-controller/src/lib.rs` (pin parsing, catalog restriction,
  preflight, retry/recovery selection), `apps/agent-controller/src/catalog_sync.rs`
  (существующий `CatalogStatus`, без второго механизма),
  `apps/server/src/managed_job_intents.rs` (durable deployment идентичность в
  ответах intent/retry), `apps/server/src/agent_runs.rs` (запись/чтение
  deployment version, если её не хватает retry-пути), тесты controller/server.
- Данные: существующие `agent_run.deployment_id/deployment_version`,
  `managed_job_intent.deployment_catalog_entity_id`,
  `selection_explanation`; новых таблиц не требуется. Если версия deployment
  не сохраняется намерением, она добавляется в существующую durable запись,
  а не в параллельную.
- Статус: D1–D3 приняты; постановка на merge владельцем. Реализация — после
  merge и adoption, отдельным MR.
