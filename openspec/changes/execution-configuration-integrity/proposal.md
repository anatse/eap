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

Новая capability `execution-configuration-integrity`:

- Задача MAY закрепить исполняемую конфигурацию: профиль и его версию,
  deployment и его версию. Пин профиля уже существует; добавляется
  необязательный sibling-тег deployment. Версия профиля фиксирует модель,
  advisor, лимиты, `max_attempts` и image digest; версия deployment фиксирует
  endpoint, provider и token quota. Отдельной параллельной системы выбора
  runtime не вводится.
- Dispatch MUST проверять эффективную конфигурацию до создания Job/первого
  model call: pinned-задача исполняется только из подтверждённого платформой
  каталога и только с закреплёнными profile+version и deployment+version.
  Несовпадение, отсутствие, disabled/stale сущность или неподходящий runtime
  assignment блокируют dispatch с причиной и expected/actual, без fallback.
- Закрепление сохраняется на retry, checkpoint resume, recovery и
  последующее continuation: конфигурация берётся из durable записи, а не
  выбирается заново; used budget не сбрасывается, число attempts не
  увеличивается, подтверждённые side effects не повторяются.
- Отзыв прав и security-проверки всегда сильнее пина: пин не восстанавливает
  отозванный grant и не ослабляет admission/риск-политику.
- Незакреплённые задачи продолжают автоматический runtime resolution без
  изменения поведения.

**Не входит:** новый резолвер runtime; новая система бюджета; Agent Autonomy
Policy; Human Approval Continuation (S2); гарантия точного денежного бюджета
(квота остаётся приблизительной, REQ-AOBS-005); повышение `max_attempts` или
ослабление лимитов ради продолжения.

## Impact

- Capability: новая `execution-configuration-integrity`; использует
  `managed-agent-operability` (диагностика старта), `agent-autonomy-policy`
  (design §5), `model-deployment-token-budget` (token quota/usage),
  `long-run-grant-and-advisor-reachability` (advisor), `agent-work-continuity`
  (resume/recovery).
- Код: `apps/agent-controller/src/lib.rs` (pin parsing, catalog restriction,
  preflight, retry/recovery selection), `apps/agent-controller/src/catalog_sync.rs`
  (использовать существующий `CatalogStatus`, без второго механизма),
  `apps/server/src/managed_job_intents.rs` (durable deployment идентичность в
  ответах intent/retry), `apps/server/src/agent_runs.rs` (запись/чтение
  deployment version, если её не хватает retry-пути), тесты controller/server.
- Данные: существующие `agent_run.deployment_id/deployment_version`,
  `managed_job_intent.deployment_catalog_entity_id`,
  `selection_explanation`; новых таблиц не требуется. Если версия deployment
  не сохраняется намерением, она добавляется в существующую durable запись,
  а не в параллельную.
- Статус: постановка на review. Реализация — после merge и adoption.
