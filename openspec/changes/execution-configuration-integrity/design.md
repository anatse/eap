# Execution Configuration Integrity — design

Основание: F9b (run `2df0fb10`), [agent-autonomy-policy design §5](../agent-autonomy-policy/design.md),
[owner design review](../../changes/performance-resource-efficiency-audit/evidence/owner-design-review-next-stage.md).
Проверено на `master` = `4c8782a2b`.

Статус: Owner Design Review проведён; D1–D3 приняты с уточнениями
(2026-12-06). Реализация — после merge постановки и adoption.

## 1. Что уже есть (не дублировать)

| Механизм | Где | Что даёт |
|---|---|---|
| Пин профиля | `product-process-profile:<id>@<version>`; `apps/agent-controller/src/lib.rs:1770,1785` | `catalog.for_profile(id, version)`; отсутствие профиля — `NoEligibleProfile`, без fallback |
| Каталог и ETag | `apps/agent-controller/src/catalog_sync.rs` | `CatalogSource::{Env,Platform,LastGood}`, ETag, статус и возраст; плохой ответ не заменяет хороший |
| Durable intent | `apps/server/src/managed_job_intents.rs` | profile id/version, deployment id, `selection_explanation`, operation key, attempt fence |
| Run как durable запись | `create_agent_run`, `apps/agent-controller/src/lib.rs:2964` | `deployment_id` + `deployment_version` уже пишутся при создании Run |
| Retry/recovery | `persisted_profile_selection`, `:3197`; `reconcile_managed_intents` `:3461`; `reconcile_managed_retries` `:3959` | продолжение по durable profile id/version |
| Token quota | `crates/model-core/src/admission.rs`, `budget.rs`; REQ-AOBS-004/005 | deployment-level окно и резерв; приблизительность честно показывается |
| Диагностика старта | `StartDiagnosticCode`, `record_dispatch_evaluation` | причина и стадия отказа в task/Run истории |

## 2. D1 — Deployment sibling pin (ACCEPTED with constraints)

Пин — это два необязательных sibling-тега в `skill_tags` задачи:

- `product-process-profile:<profile_id>@<version>` — уже существует;
- `product-process-deployment:<deployment_id>@<version>` — принимается как
  расширение существующего механизма, не новый runtime resolver.

Тег выражает **утверждённое требование к исполнению**, но не является
самостоятельным источником authorization. Поэтому проверка пина включает:

- валидацию ID и версии (непустой id, версия > 0, один тег каждого вида);
- проверку scope и полномочий: кто и в каком репозитории вправе утвердить
  deployment;
- совместимость с профилем: deployment должен быть тем, который профиль
  допускает; конфликтующая или неоднозначная пара отклоняется;
- запрет несанкционированного изменения pin (агент не снимает и не заменяет
  ограничение владельца);
- сохранение effective configuration в существующих durable intent/Run
  contracts, а не в параллельной таблице.

Fallback на другую версию явно закреплённого компонента запрещён. Ручное
редактирование служебных тегов не должно оставаться обязательным
пользовательским сценарием: долгосрочно pin ставит seed/adoption или
уполномоченный оператор (D3).

## 3. D2 — Auto / Partial / Full (ACCEPTED with explicit semantics)

Различаются три режима:

1. **Auto Resolution** — ни профиль, ни deployment не закреплены; оба
   выбираются существующей policy.
2. **Partial Pin** — закреплён профиль; deployment разрешается существующим
   resolver. Закреплённый профиль обязателен и не подменяется.
3. **Full Pin** — закреплены и профиль, и deployment; оба обязательны.
   Диагностические benchmark-runs используют Full Pin.

Незакреплённые компоненты могут выбираться автоматически **только при
первоначальном разрешении**. После создания durable execution intent
фактически разрешённая конфигурация сохраняется независимо от исходного
режима, и её незаметная замена запрещена между dispatch, worker startup,
retry, recovery и continuation.

Partial Pin не ослабляет обязательные бюджетные, security и engineering
constraints: версия профиля по-прежнему фиксирует лимиты, advisor,
`max_attempts` и образ, а deployment проходит действующий admission.
S3 не расширяется другими комбинациями пина без необходимости.

## 4. D3 — Источник deployment pin (ACCEPTED)

Утверждённый deployment pin ставит seed/adoption либо уполномоченный
оператор. Controller **не выставляет и не изменяет pin от имени владельца**.
Controller выполняет:

- разрешение конфигурации;
- preflight;
- проверку соответствия;
- сохранение фактически выбранной конфигурации;
- диагностику блокировки.

Сохранение результата автоматического resolution не является изменением
исходного execution intent задачи. Агент не может самостоятельно снять или
заменить ограничение владельца либо расширить собственные полномочия.

## 5. D4 — Catalog freshness guard (fail-closed)

Pinned-задача (Partial или Full) исполняется только при
`CatalogStatus.source == Platform`. `Env` и `LastGood` блокируют dispatch:
bootstrap мог не знать о согласованных сущностях, а last-good — устареть.
Проверки источника недостаточно; preflight обязан подтвердить **фактическое
соответствие** утверждённой конфигурации:

- актуальность каталога и ETag (не только `source`);
- точное совпадение `profile_id/version` и `deployment_id/version`;
- deployment не отключён и доступен;
- полномочия не отозваны;
- несколько controller не расходятся: каждый сверяет durable запись с
  каталогом, который он авторитетно подтвердил;
- гонка между preflight и dispatch: selection фиксируется в intent, Run
  пишет фактические id/version; reconciliation сверяет запись, а не
  пересчитывает её;
- изменение конфигурации между dispatch и первым model call: worker получает
  уже зафиксированную конфигурацию, а gateway admission проверяет текущую
  доступность deployment; отключённый deployment блокирует вызов.

Если авторитетно подтвердить закреплённую конфигурацию нельзя — fail-closed.
Рестарт controller не является штатным способом применить изменение
каталога; второй механизм синхронизации не создаётся.

## 6. D5 — Preflight

Preflight — чистая проверка выбранной конфигурации против пина и durable
записи, выполняемая в трёх точках, до создания Job:

1. `dispatch_managed_plan` — после `dispatch`-selection и до
   `reserve_managed_intent`/lease/`prepare_managed_run`;
2. `reconcile_managed_intents` — до `build_job_spec` для уже durable intent;
3. `reconcile_managed_retries` — до `build_job_spec`/`prepare_managed_retry_run`.

Сравниваются `profile.id`, `profile.version`, `deployment.id`,
`deployment.version` с закреплёнными (из тегов для первого dispatch; из
durable intent/Run для продолжений). Несовпадение или недоступность дают
`state=blocked|pending` с причиной и expected/actual; Job не создаётся,
платный model call не происходит. Fallback на другой профиль/deployment
запрещён.

## 7. D6 — Контракт будущего continuation (основа S2)

S3 сохраняет закреплённую effective configuration при retry, checkpoint
resume и recovery согласно действующим lifecycle contracts. При каждом
продолжении заново проверяются:

- актуальные полномочия;
- доступность deployment;
- действующие security policies;
- остаток бюджета;
- ограничения `attempts`;
- совместимость checkpoint.

Использованный бюджет не обнуляется; отозванные полномочия не
восстанавливаются; приблизительная deployment quota не превращается в
заявленную строгую гарантию совокупного расхода. Интеграция
approval → continuation в S3 не реализуется (S2 DEFER).

## 8. D7 — Границы полномочий и бюджета

Пин не является полномочием. Отозванный grant, истёкший PAT, снятая
permission, риск-политика и admission проверяются как раньше и сильнее
пина. Pinned-задача не получает доступ к сущности, которую платформа
отключила или сделала недоступной.

Пин не гарантирует денежный бюджет. `token_limit`/окно остаются
deployment-level и приблизительными (REQ-AOBS-005); preflight показывает
недоступность/disabled, но не выдаёт остаток за гарантию. `max_attempts` и
лимиты берутся из закреплённой версии профиля и не повышаются.

## 9. D8 — Диагностика для владельца

Используются существующие `StartDiagnosticCode` и `record_dispatch_evaluation`:
причина (`catalog_not_confirmed`, `binding_invalid`, `selection_mismatch`,
`pinned_deployment_unavailable`, `pinned_profile_unavailable`,
`pin_unauthorized`) и expected/actual конфигурация. Новый экран не вводится;
owner видит причину в task/Run истории, как требует REQ-MAR-001. Секреты и
ключи не попадают в диагностику.

## 10. Открытые решения

Архитектурных развилок не осталось: D1–D3 приняты, порядок и границы
зафиксированы. Единственный follow-up вне S3 — убрать обязательное ручное
редактирование служебных тегов из пользовательского сценария (seed/adoption
или операторский интерфейс); это не меняет контракт S3.

## 11. Соответствие AC

| AC | Где закрывается |
|---|---|
| AC-01 закреплённая конфигурация используется | D1, D2, D5 |
| AC-02 stale snapshot блокирует | D4 |
| AC-03 недоступная конфигурация блокирует до model call | D4, D5 |
| AC-04 no-quota deployment не заменяет закреплённый | D1 (deployment+version), D5 |
| AC-05 advisor ON не заменяет согласованный OFF | D1/D2 (версия профиля) |
| AC-06 attempts не увеличиваются | D7 |
| AC-07 смена каталога между preflight и dispatch не обходит | D4, D5 |
| AC-08 автоматический resolution сохраняется | D2, D5 (Auto Resolution) |
| AC-09 owner видит причину и expected/actual | D8 |
| AC-10 retry/recovery не ослабляют | D6 |
| AC-11 отозванные полномочия/security сильнее пина | D7 |
| AC-12 приблизительный расход не выдаётся за гарантию | D7 |
| AC-13 red→green/acceptance/checkpoint/fencing/merge contracts сохранены | D6, задачи 1.5–1.6 |
