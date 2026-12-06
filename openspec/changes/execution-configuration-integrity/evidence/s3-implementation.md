# S3 Execution Configuration Integrity — evidence реализации

Основание: [design.md](../design.md), [tasks.md](../tasks.md). Owner Design
Review D1–D3 и замечания ECI-R1…R4 учтены в задачах 1.1–1.7.

- База: dogfood `master` = `77cc12a69` (merge постановки).
- Ветка реализации: `agent-s3-eci-implementation`.
- MR: `61ce6197-a61a-4b1d-8650-da48059f7450` (Draft, merge — человек).
- Платные benchmark-прогоны не запускались; run `2df0fb10` не возобновлялся.

## Коммиты по задачам

| Задача | Коммит | Что закрыто |
|---|---|---|
| 1.1 | `4f875269` | `ExecutionPin`: profile + sibling deployment, валидация формата/дублей/сироты |
| 1.2 | `90ea5682` | Auto / Partial / Full: ограничение каталога профилем и deployment |
| 1.3 | `dd8c7c4c` | fail-closed по каталогу, наличие/ready/связь компонентов, `CatalogHandle::snapshot()` |
| 1.4 | `eb35b2ff` | durable deployment в Run, продолжение по записи, legacy guard |
| 1.5 | `82d51154` | preflight selection + отказ admission при другой версии deployment |
| 1.6 | `28528326`, `6052dcf3` | запрет агенту менять pin (ECI-R1), advisor OFF regression (AC-05) |
| 1.7 | этот файл | evidence и границы |

## Red → green

Все тесты сначала увидены красными на прежнем поведении (guard снят), затем
зелёными после правки. Команды выполнялись с
`CARGO_TARGET_DIR=… TMPDIR=/home/tolik/tmp`; сборка в `/tmp` не помещается.

| Проверка | Тест | Красное | Зелёное |
|---|---|---|---|
| 1.1 парсер | `execution_pin_distinguishes_full_partial_and_auto`, `a_malformed_or_ambiguous_execution_pin_is_rejected` | deployment-тег игнорировался, сирота принималась | оба passed |
| 1.2 режимы | `full_partial_and_auto_pins_restrict_the_catalog_as_decided` | deployment-фильтр снят → в каталоге оставались d1+d2 | passed |
| 1.3 каталог | `a_pinned_task_requires_a_confirmed_catalog_while_auto_resolution_does_not`, `unavailable_or_unlinked_pinned_components_are_reported` | source/violation проверки отключены → pinned проходил из Env/LastGood | passed |
| 1.3 snapshot | `snapshot_returns_the_catalog_and_its_own_status_together` | одно чтение под lock; структурная проверка | passed |
| 1.4 продолжение | `persisted_intent_keeps_the_profile_identity_across_reconciliation` | проверка expected deployment снята → runtime d1 выбирался для пина d2 | passed |
| 1.5 admission | `admit_and_receipt_refuse_a_deployment_the_run_is_not_pinned_to` | версия не проверялась → admission 201 на v2 при Run v1 | passed (409) |
| 1.5 selection | `a_selection_that_differs_from_the_pin_is_refused` | проверка отключена → чужой deployment принимался | passed |
| 1.6 ECI-R1 | `an_agent_cannot_change_an_execution_pin_but_can_change_ordinary_tags` | guard снят → агент удалял pin с 200 | passed (403, обычные теги меняются) |

Отдельно: `cargo check --locked -p server` — зелёный; серверный admission-тест
исполняется на настоящем disposable PostgreSQL и HTTP-роуте.

## Соответствие AC и замечаниям

- AC-01: `ExecutionPin` и `catalog_for_task` сохраняют ровно утверждённую пару;
  `selection_matches_pin` отказывает расхождению.
- AC-02/03: `pinned_dispatch_block` требует `Platform` без ошибки; отсутствие,
  disabled или несвязанный компонент блокируют до Job.
- AC-04: deployment+version закреплены; `token_limit` в теле deployment не
  участвует в выборе, поэтому другой deployment с квотой не подставляется.
- AC-05: версия профиля фиксирует advisor; regression с advisor ON v6 и
  pinned v7 OFF.
- AC-06/10: `max_attempts`, used budget и operation key не пересчитываются.
- AC-07: `CatalogHandle::snapshot()` читает каталог и статус под одним lock;
  selection фиксируется в intent/Run.
- AC-08: unpinned задачи сохраняют Auto Resolution из любого источника.
- AC-09: причина блокировки называет expected/actual; секреты не пишутся.
- AC-11: pin не является полномочием; grant/admission проверяются раньше.
- AC-12: квота остаётся приблизительной (REQ-AOBS-005), новых гарантий нет.
- AC-13: checkpoint/fencing/merge contracts не менялись.
- ECI-R1: PATCH задачи агентом не может добавить/заменить/удалить pin; обычные
  теги работают; human/seed/adoption сохраняют полномочие.
- ECI-R2: одно чтение `snapshot()`; ETag/source/confirmed_at одного снимка.
- ECI-R3: admission отвергает другую версию deployment до оплачиваемого вызова;
  advisor называет свой deployment и не путается с executor-пином.
- ECI-R4: Run/intent с записанной конфигурацией продолжается; без записи —
  блокировка с диагностикой; checkpoints и активные attempts не трогаются;
  escalation может один раз разрешить deployment нового профиля.

## Границы доказательства

- Живой managed dispatch на платном deployment не запускался. Доказаны парсер,
  выбор, preflight, admission-роут и red→green на реальном коде; живой прогон
  остаётся за владельцем после merge.
- Deployment version проверяется по текущей записи каталога; изменение версии
  блокирует вызов fail-closed. Отдельного хранения «тела версии» не вводилось.
- Pre-S3 intent без записи deployment блокируется при reconciliation; это
  ожидаемое поведение R4, а не потеря checkpoint.
