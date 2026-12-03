# План — брошенный run в `created`

Опирается на `task_has_live_run` (`crates/metadata/src/agent_task.rs`) и проверку идущих run'ов в `delete` каталога
(`crates/metadata/src/model_catalog.rs`). Каждый тест сначала наблюдается красным при снятой защите, тесты исполняют настоящую базу
(`test_support::ephemeral_db_pool`) и настоящие маршруты.

## 1. Платформа

- [x] 1.1 Общее условие «run идёт» (SCR-D1, SCR-D2) в трёх проверках: смена времени, возврат отменённой, удаление профиля/
  deployment/Runtime (Sonnet; REQ-SCR-001, REQ-SCR-002; доказательство: тест на настоящей базе — run `created` 25 часов назад не
  мешает ни смене времени, ни возврату, ни удалению профиля; run `created` час назад и `running` 25 часов назад мешают всем трём;
  красные при снятии срока и при снятии самой проверки; ловушка: срок посчитан от `started_at`, который у брошенного run'а пуст,
  и условие всегда истинно).
  Доказано (настоящая база и маршруты; `an_abandoned_created_run_does_not_hold_back_a_task_but_a_fresh_or_a_running_one_does` и
  расширенный `a_catalog_entity_is_deleted_softly_…`): run `created` 25 часов назад не мешает смене времени, возврату отменённой
  задачи и удалению профиля, deployment и провайдера; run `created` час назад мешает всем; `running` 30 часов мешает; intent
  `run_created` следует за своим run'ом (брошенный не мешает, свежий мешает). Мутации красные: брошенный всё ещё считается,
  `running` не считается, intent не учитывает брошенность, срок не наступает никогда. Общая пара функций `run_under_way_sql` и
  `run_abandoned_sql` в `crates/metadata/src/agent_run.rs`, константа `ABANDONED_CREATED_RUN_HOURS` = 24.

## 2. Документация

- [x] 2.1 `docs/ru/manual` (4.12 и 13.1.2): что такое «идущий run» и что брошенный не считается; `openspec/project.md`: запись о
  `waiting_human` (SCR-D3) (Sonnet; зависит от 1.1; доказательство: названия и срок совпадают с кодом).
  Сделано: `docs/ru/manual/04-repositories.md` (4.12, «Что считается идущим запуском»), `13-devops-and-deployment.md` (13.1.2), `openspec/project.md`; срок 24 часа и перечень статусов сверены с `run_under_way_sql`.
