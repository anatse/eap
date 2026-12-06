# Execution Configuration Integrity — design

Основание: F9b (run `2df0fb10`), [agent-autonomy-policy design §5](../agent-autonomy-policy/design.md),
[owner design review](../../changes/performance-resource-efficiency-audit/evidence/owner-design-review-next-stage.md).
Проверено на `master` = `4c8782a2b`.

## 1. Что уже есть (не дублировать)

| Механизм | Где | Что даёт |
|---|---|---|
| Пин профиля | `product-process-profile:<id>@<version>`; `apps/agent-controller/src/lib.rs:1770,1785` | `catalog.for_profile(id, version)`; отсутствие профиля — `NoEligibleProfile`, без fallback |
| Каталог и ETag | `apps/agent-controller/src/catalog_sync.rs` | `CatalogSource::{Env,Platform,LastGood}`, статус и возраст; плохой ответ не заменяет хороший |
| Durable intent | `apps/server/src/managed_job_intents.rs` | profile id/version, deployment id, `selection_explanation`, operation key, attempt fence |
| Run как durable запись | `create_agent_run`, `apps/agent-controller/src/lib.rs:2964` | `deployment_id` + `deployment_version` уже пишутся при создании Run |
| Retry/recovery | `persisted_profile_selection`, `apps/agent-controller/src/lib.rs:3197`; `reconcile_managed_intents` `:3461`; `reconcile_managed_retries` `:3959` | продолжение по durable profile id/version |
| Token quota | `crates/model-core/src/admission.rs`, `budget.rs`; REQ-AOBS-004/005 | deployment-level окно и резерв; приблизительность честно показывается |
| Диагностика старта | `StartDiagnosticCode`, `record_dispatch_evaluation` | причина и стадия отказа в task/Run истории |

## 2. Решение D1 — что именно закрепляется

Пин — это два необязательных sibling-тега в `skill_tags` задачи:

- `product-process-profile:<profile_id>@<version>` — уже существует;
- `product-process-deployment:<deployment_id>@<version>` — новый.

Оба тега разбираются в одном месте. Допускается ноль или один тег каждого
вида; пустой id, нулевая версия, неверный формат или дубль блокируют dispatch
как `BindingInvalid`. Пин deployment без пина профиля не даёт осмысленной
пары и блокируется.

Версия профиля фиксирует модель, advisor, лимиты, `max_attempts` и image
digest. Версия deployment фиксирует endpoint, provider и token quota. Runtime
assignment — это связь профиля с deployment; отдельного значения runtime в
пине нет. Pinned-задача принимает только assignment, который указывает ровно
на закреплённые `deployment_id`+`version`; изменившийся assignment — это
несовпадение, а не повод выбрать другой deployment. Так пин покрывает AC-01
без новой таблицы и без второго резолвера.

Задача с одним профилем (без тега deployment) остаётся частично закреплённой:
профиль и его версия не подменяются, deployment берётся из assignment и
фиксируется в Run при первом dispatch; последующие попытки обязаны
использовать именно эту запись. Полностью закреплённая конфигурация — оба
тега.

## 3. Решение D2 — каталог

Pinned-задача (любой из тегов) исполняется только при
`CatalogStatus.source == Platform`. `Env` и `LastGood` блокируют dispatch:
bootstrap мог не знать о согласованных сущностях, а last-good — устареть.
Причина называется в диагностике. Unpinned-задача по-прежнему может
использовать любой снапшот, который держит controller: поведение обычных
задач не меняется.

Это использует существующий `catalog_sync.rs`; второй sync/refresh не
вводится. Рестарт controller не является способом «починить» устаревший
снапшот.

## 4. Решение D3 — где preflight

Preflight — чистая проверка выбранной конфигурации против пина,
выполняемая в трёх точках, до создания Job:

1. `dispatch_managed_plan` — после `dispatch`-selection и до
   `reserve_managed_intent`/lease/`prepare_managed_run`;
2. `reconcile_managed_intents` — до `build_job_spec` для уже durable intent;
3. `reconcile_managed_retries` — до `build_job_spec`/`prepare_managed_retry_run`.

В каждой точке сравниваются `profile.id`, `profile.version`, `deployment.id`,
`deployment.version` с закреплёнными (из тегов для первого dispatch; из
durable intent/Run для продолжений). Несовпадение или недоступность дают
`state=blocked|pending` с причиной и expected/actual; Job не создаётся,
платный model call не происходит. Fallback на другой профиль/deployment
запрещён.

Между preflight и созданием Job controller использует один и тот же снапшот
каталога; selection фиксируется в intent, а Run пишет фактические
`deployment_id/version`. Поэтому смена каталога после preflight не может
незаметно подменить конфигурацию: следующая reconciliation увидит
расхождение и заблокирует продолжение.

## 5. Решение D4 — retry, resume, recovery

`persisted_profile_selection` сейчас находит профиль по id/version, а
deployment — по текущему runtime assignment
(`apps/agent-controller/src/lib.rs:3197`). Это и есть точка молчаливой
подмены. Вместо неё:

- для intent, у которого уже есть Run, ожидаемые `deployment_id/version`
  берутся из Run/`selection_explanation` и передаются в
  `persisted_profile_selection` как обязательные;
- для retry — из родительского Run; `ManagedJobRetry`/ответ intent получает
  недостающие поля версии deployment из существующей durable записи;
- assignment, указывающий на другой deployment или версию, блокирует
  продолжение с причиной, а не пересоздаёт конфигурацию.

`attempt`/`max_attempts`, used budget, operation key и checkpoint/fencing не
пересчитываются и не сбрасываются: это существующие механизмы, пин только
запрещает менять конфигурацию. Повтор подтверждённого side effect не
разрешается; unknown остаётся unknown.

## 6. Решение D5 — границы полномочий и бюджета

Пин не является полномочием. Отозванный grant, истёкший PAT, снятая
permission, риск-политика и admission проверяются как раньше и сильнее
пина. Pinned-задача не получает доступ к сущности, которую платформа
отключила или сделала недоступной.

Пин не гарантирует денежный бюджет. `token_limit`/окно остаются
deployment-level и приблизительными (REQ-AOBS-005); preflight показывает
недоступность/disabled, но не выдаёт остаток за гарантию. `max_attempts` и
лимиты берутся из закреплённой версии профиля и не повышаются.

## 7. Диагностика для владельца

Используются существующие `StartDiagnosticCode` и `record_dispatch_evaluation`:
причина (`catalog_not_confirmed`, `binding_invalid`, `selection_mismatch`,
`pinned_deployment_unavailable`, `pinned_profile_unavailable`) и
expected/actual конфигурация. Новый экран не вводится; owner видит причину в
task/Run истории, как требует REQ-MAR-001. Секреты и ключи не попадают в
диагностику.

## 8. Открытые решения владельца

1. **Формат deployment-пина.** Предлагается sibling-тег
   `product-process-deployment:<id>@<version>`. Альтернатива — расширять
   существующий тег профиля; она ломает обратную совместимость чтения старых
   тегов. Рекомендация — sibling-тег.
2. **Полнота пина для benchmark-задач.** Предлагается требовать оба тега для
   «согласованной» конфигурации; профиль без deployment-тега считается
   частичным пином. Подтвердить, что частичный пин допустим для обычных
   process-задач.
3. **Кто выставляет deployment-тег.** Предлагается, чтобы его ставил тот же
   путь, который создаёт benchmark/process-задачу (seed/оператор), а не
   controller: controller не должен угадывать согласованную конфигурацию.
   Подтвердить для process-as-spine задач.

## 9. Соответствие AC

| AC | Где закрывается |
|---|---|
| AC-01 закреплённая конфигурация используется | D1, D3 |
| AC-02 stale snapshot блокирует | D2 |
| AC-03 недоступная конфигурация блокирует до model call | D2, D3 |
| AC-04 no-quota deployment не заменяет закреплённый | D1 (deployment+version), D3 |
| AC-05 advisor ON не заменяет согласованный OFF | D1 (версия профиля) |
| AC-06 attempts не увеличиваются | D5 |
| AC-07 смена каталога между preflight и dispatch не обходит | D3 (снапшот + durable Run) |
| AC-08 автоматический resolution сохраняется | D2 (unpinned) |
| AC-09 owner видит причину и expected/actual | D7 |
| AC-10 retry/recovery не ослабляют | D4 |
| AC-11 отозванные полномочия/security сильнее пина | D5 |
| AC-12 приблизительный расход не выдаётся за гарантию | D5 |
| AC-13 red→green/acceptance/checkpoint/fencing/merge contracts сохранены | D4, задачи 3–4 |
