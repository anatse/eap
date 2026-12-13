# SDEL L2 — пакет обоснования понижения required-сценариев

Состав пакета (принят владельцем 2026-12-13):

- baseline required: 24;
- candidate required: 12;
- required → optional (downgrades): 12;
- removals: 0.

Восстановление трёх обязательств (REQ-SDEL-002 ×2, REQ-SDEL-003 ×1) — это
задача 2.2: correction-artifacts, отказ фиктивной `MODIFIED` delta и trace
после archive реализованы и имеют исполняемую проверку на голове кандидата.
Прежняя редакция пакета (9 required / 15 downgrades) относилась к кандидату
2.1 и в §3 сохраняет силу только для оставшихся двенадцати сценариев.

Pinned coordinates (candidate SHA, target-base, target branch, accepted baseline,
binding generation) и fingerprints в этом файле намеренно НЕ записываются: файл
входит в коммит, который сам меняет голову кандидата, а fingerprint зависит от
текста сценария, который этот же коммит и правит. Координаты и fingerprints
фиксируются отдельной durable decision record после стабилизации головы и
перепроверяются непосредственно перед выдачей авторизаций.

## 1. Обязательства, остающиеся required (12)

Каждое подтверждено объявленной задачей .platform/tasks.yaml и trusted
exact-SHA acceptance на голове кандидата.

| # | Requirement | Scenario | Canonical ID | verify context | Adopted task |
|---|---|---|---|---|---|
| 1 | REQ-SDEL-001 | Функциональное изменение без delta | PROV-SCEN-REQ-SDEL-001-Функциональное-изменение-без-delta | ci/sdel-functional-without-delta | 2.1 (cc39d0b9) |
| 2 | REQ-SDEL-001 | Классификация не подменяет repository change | PROV-SCEN-REQ-SDEL-001-Классификация-не-подменяет-repository-change | ci/sdel-classification-bypass | 2.1 (cc39d0b9) |
| 3 | REQ-SDEL-002 | Исправление без delta | PROV-SCEN-REQ-SDEL-002-Исправление-без-delta | ci/sdel-correction-without-delta | 2.2 (48bbb89e) |
| 4 | REQ-SDEL-002 | Фиктивная delta | PROV-SCEN-REQ-SDEL-002-Фиктивная-delta | ci/sdel-fictional-modified-delta | 2.2 (48bbb89e) |
| 5 | REQ-SDEL-003 | Trace после archive | PROV-SCEN-REQ-SDEL-003-trace-после-archive | ci/sdel-correction-trace | 2.2 (48bbb89e) |
| 6 | REQ-SDEL-004 | Задача материализована под hold | PROV-SCEN-REQ-SDEL-004-Задача-материализована-под-hold | ci/sdel-l1-adoption-held-change | 1.1–1.3 (460b2376) |
| 7 | REQ-SDEL-004 | Change hold против task release | PROV-SCEN-REQ-SDEL-004-change-hold-против-task-release | ci/sdel-l1-change-hold-blocks-claim | 1.2 (dbe4a09e) |
| 8 | REQ-SDEL-004 | Task hold переживает release change | PROV-SCEN-REQ-SDEL-004-task-hold-переживает-release-change | ci/sdel-l1-task-hold-survives-release | 1.1–1.3 (460b2376) |
| 9 | REQ-SDEL-005 | Held task не запускается | PROV-SCEN-REQ-SDEL-005-held-task-не-запускается | ci/sdel-l1-held-task-no-run | 1.1–1.3 (460b2376) |
| 10 | REQ-SDEL-009 | Redeploy не запускает blocked | PROV-SCEN-REQ-SDEL-009-redeploy-не-запускает-blocked | ci/sdel-l1-cancelled-stay-blocked | 1.3 (1d0d4431) |
| 11 | REQ-SDEL-009 | Старый controller и новый hold | PROV-SCEN-REQ-SDEL-009-Старый-controller-и-новый-hold | ci/sdel-l1-old-controller-hold | 1.3 (1d0d4431) |
| 12 | REQ-SDEL-009 | Pending intent предыдущей версии | PROV-SCEN-REQ-SDEL-009-pending-intent-предыдущей-версии | ci/sdel-l1-pending-intent-held | 1.3 (1d0d4431) |

Семь восстановленных обязательств L1 (строки 6–12) остаются required: их
реализация влита в кандидат и имеет исполняемую проверку. Три восстановленных
обязательства L2 (строки 3–5) реализованы в 2.2.

## 2. Проверка acceptance bindings (12/12)

Проверено: verify command в OpenSpec совпадает с командой объявленной задачи;
Cargo-таргет существует; фильтр — имя реального теста; assertions теста
покрывают нормативное обязательство сценария.

| verify context | declared task | исполняемый тест | что именно утверждает |
|---|---|---|---|
| ci/sdel-functional-without-delta | sdel-change-class | spec lib proposal_check::tests::a_functional_change_without_a_delta_is_refused | functional change без нормативной delta отвергается |
| ci/sdel-classification-bypass | sdel-change-class | spec lib proposal_check::tests::a_nonfunctional_class_cannot_add_requirements | нефункциональный класс не может ADD-ить требования |
| ci/sdel-correction-without-delta | sdel-correction-without-delta | spec lib proposal_check::tests::an_implementation_correction_with_refs_is_accepted_without_a_normative_delta и …::an_implementation_correction_without_its_artifacts_is_refused | correction с refs и пятью артефактами принимается без delta; correction без артефактов (или с пустым полем) отклоняется |
| ci/sdel-fictional-modified-delta | sdel-fictional-modified-delta | spec lib proposal_check::tests::a_modified_delta_that_repeats_the_accepted_requirement_is_refused | MODIFIED delta, дословно повторяющая принятое требование, отклоняется; изменённая — нет |
| ci/sdel-correction-trace | sdel-correction-trace | server tests::spec_trace_tests::the_trace_of_a_task_reads_runs_merge_requests_and_the_verdict_from_platform_records | trace заархивированного change отдаёт requirement reference, source SHA и evidence |
| ci/sdel-l1-adoption-held-change | sdel-l1-adoption-held-change | metadata lib adoption_holds_the_change_and_a_task_specific_hold_survives_change_release | adoption держит change, задача не claim-абельна, повторная adoption не плодит задач и не снимает hold |
| ci/sdel-l1-change-hold-blocks-claim | sdel-l1-change-hold-blocks-claim | metadata lib change_hold_again_does_not_rewrite_task_state_and_a_task_hold_survives | task release не обходит change hold: claim отвергается |
| ci/sdel-l1-task-hold-survives-release | sdel-l1-task-hold-survives-release | metadata lib adoption_holds_the_change_and_a_task_specific_hold_survives_change_release | release всего change не снимает task-specific hold |
| ci/sdel-l1-held-task-no-run | sdel-l1-held-task-no-run | server lib a_held_task_cannot_be_claimed_or_start_a_run_until_a_person_releases_it | held task: claim 409 и Run creation 409; release человеком возвращает claim-абельность |
| ci/sdel-l1-cancelled-stay-blocked | sdel-l1-cancelled-stay-blocked | server lib an_intent_of_a_cancelled_done_or_blocked_task_is_never_leased | intent cancelled/done/blocked задачи не получает lease → новый Run не создаётся |
| ci/sdel-l1-old-controller-hold | sdel-l1-old-controller-hold | server lib a_held_task_cannot_be_claimed_or_start_a_run_until_a_person_releases_it | старый controller не обходит hold через создание Run (409) |
| ci/sdel-l1-pending-intent-held | sdel-l1-pending-intent-held | server lib a_change_hold_keeps_undispatched_tasks_and_pending_intents_away_from_the_controller | pending intent и undispatched task не доходят до controller, пока change held |

Как проверялось восстановление трёх обязательств 2.2:

- каждый из трёх тестов был увиден красным на реализации без проверки, и
  зелёным с ней (REQ-AWA: тест — доказательство только после красного);
- `a_modified_delta_that_repeats_the_accepted_requirement_is_refused` красный,
  если убрать сравнение с принятым текстом; зелёный — с ним;
- `an_implementation_correction_without_its_artifacts_is_refused` красный, если
  убрать проверку артефактов;
- trace-тест читает настоящий `get_change_trace` по заархивированному change и
  падает, если в ответе нет `correction.requirements`, `correction.verification`
  или `source_sha`.

Исправлено при этих проверках (test-only, не ослабляет enforcement):

- `spec_trace_tests` был красным на master не из-за trace: adoption теперь
  создаёт held change (REQ-SDEL-004), а fixture шла сразу к claim. Добавлен
  `release_execution_for_change` — тот же шаг, который делает владелец.

## 3. Понижаемые обязательства (12)

Условие восстановления для всех двенадцати одно и проверяемо: обязательство
возвращается в required, когда названная adopted task переходит в done и для
сценария появляется trusted exact-SHA acceptance на актуальной голове
кандидата. До этого сценарий остаётся optional и НЕ засчитывается как
выполненный — отсутствие проверки не выдаётся за успех.

| # | Requirement | Scenario | Canonical ID | Rationale | Adopted task |
|---|---|---|---|---|---|
| 1 | REQ-SDEL-005 | Released task ждёт DAG | PROV-SCEN-REQ-SDEL-005-released-task-ждёт-dag | Ожидание DAG после release — свойство execution start policy (3.3). Кандидат снимает hold, но policy ещё не введена. | 3.3 (459118f3) |
| 2 | REQ-SDEL-006 | Strict совместим с auto-release | PROV-SCEN-REQ-SDEL-006-strict-совместим-с-auto-release | Матрица Autonomy и auto-release не реализована в кандидате (3.3). | 3.3 (459118f3) |
| 3 | REQ-SDEL-006 | Standard не обходит hold | PROV-SCEN-REQ-SDEL-006-standard-не-обходит-hold | Требует введённой execution start policy; в кандидате Standard не различается по поведению release. | 3.3 (459118f3) |
| 4 | REQ-SDEL-006 | Hold после pending intent | PROV-SCEN-REQ-SDEL-006-hold-после-pending-intent | Переход pending intent после auto-release — 3.3. Существующий hold после pending intent покрыт required-сценарием REQ-SDEL-009. | 3.3 (459118f3) |
| 5 | REQ-SDEL-006 | Hold после claim | PROV-SCEN-REQ-SDEL-006-hold-после-claim | То же для claim-пути; поведение claim под hold уже проверяется required-сценарием REQ-SDEL-004. | 3.3 (459118f3) |
| 6 | REQ-SDEL-007 | Change-level конфигурация | PROV-SCEN-REQ-SDEL-007-change-level-конфигурация | Requested intent и resolved configuration — 3.1; в кандидате нет модели конфигурации. | 3.1 (792536cf) |
| 7 | REQ-SDEL-007 | Partial → Full | PROV-SCEN-REQ-SDEL-007-partial-full | Матрица сужения profile/deployment — 3.1. | 3.1 (792536cf) |
| 8 | REQ-SDEL-007 | Full → Auto запрещён | PROV-SCEN-REQ-SDEL-007-full-auto-запрещён | То же; запрет перехода требует самих пинов, которых в кандидате нет. | 3.1 (792536cf) |
| 9 | REQ-SDEL-008 | Legacy Partial | PROV-SCEN-REQ-SDEL-008-legacy-partial | Legacy compatibility pins — 3.2; в кандидате пинов нет. | 3.2 (2d738327) |
| 10 | REQ-SDEL-008 | Конфликт typed и legacy | PROV-SCEN-REQ-SDEL-008-Конфликт-typed-и-legacy | Fail-closed на конфликте двух источников пинов — 3.2. | 3.2 (2d738327) |
| 11 | REQ-SDEL-010 | Несколько блокеров | PROV-SCEN-REQ-SDEL-010-Несколько-блокеров | Единая eligibility projection с несколькими блокерами — 4.1; кандидат не вводит projection. | 4.1 (5e52b26f) |
| 12 | REQ-SDEL-010 | Задача без trace | PROV-SCEN-REQ-SDEL-010-Задача-без-trace | Различение задач без trace — 4.1/4.2 (REST, MCP, controller, UI). | 4.1 (5e52b26f) |

## 4. Ограничения

- Ни один сценарий не удаляется: removals = 0.
- Понижение не отменяет нормативное требование REQ-SDEL-005/006/007/008/010;
  оно снимает только обязательность exact-SHA acceptance на этом кандидате до
  реализации соответствующего adopted task.
- Понижение не является substantive authorization. Авторизацию выдаёт человек
  через authorize_required_scenario на зафиксированных координатах.
- При изменении головы кандидата, target-base или baseline авторизации
  становятся недействительными и переиздаются.
