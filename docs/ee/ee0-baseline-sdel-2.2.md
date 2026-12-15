# EE-0 Baseline: duplicate execution matrix, MR 02f263d1 (candidate 7aaa683a)

Источники: validation execution records и полные логи подов (get_validation_execution), 2026-12-13.
Исправленная редакция: итоги пересчитаны по строкам таблицы (проверка владельца принята).

## Условия

- Общий suite: execution 208c9781, 18:07:51.5–18:31:25.9 (23m34s), sha 7aaa683a, runner local.
- 12 acceptance executions 18:33:54–19:20:05.4 (интервал 46m11s), строго последовательные, все succeeded.
- Каждый acceptance execution: свежий pod, fresh git checkout, инициализация PostgreSQL,
  полная холодная компиляция workspace (сумма длительностей компиляций 42m01s), 1–2 individual теста.
- Ресурсы pod: requests 2 CPU / 8Gi, limits 4 CPU / 12Gi (зарезервировано, не фактическое потребление).

## Матрица

| execution | scenario task | individual tests | cold compile |
|---|---|---|---|
| 9a8978ef | sdel-correction-without-delta | spec::proposal_check::tests::{an_implementation_correction_with_refs_is_accepted_without_a_normative_delta, an_implementation_correction_without_its_artifacts_is_refused} | 1m10s |
| ec3dc7af | sdel-fictional-modified-delta | a_modified_delta_that_repeats_the_accepted_requirement_is_refused | 1m09s |
| a9805dd5 | sdel-correction-trace | server::tests::spec_trace_tests::the_trace_of_a_task_reads_runs_merge_requests_and_the_verdict_from_platform_records | 6m18s |
| d0d4bf9a | sdel-change-class (A) | a_functional_change_without_a_delta_is_refused; a_nonfunctional_class_cannot_add_requirements | 1m09s |
| b15ff3c8 | sdel-change-class (B) | те же 2 теста, что у A | 1m21s |
| e5a64142 | sdel-l1-adoption-held-change | agent_task::tests::adoption_holds_the_change_and_a_task_specific_hold_survives_change_release | 1m14s |
| 20f1cbaf | sdel-l1-task-hold-survives-release | тот же тест, что выше | 1m12s |
| 0bf23b76 | sdel-l1-change-hold-blocks-claim | agent_task::tests::change_hold_again_does_not_rewrite_task_state_and_a_task_hold_survives | 1m14s |
| 24462fe4 | sdel-l1-held-task-no-run | server::tests::agent_task_lifecycle::a_held_task_cannot_be_claimed_or_start_a_run_until_a_person_releases_it | 6m31s |
| b767df6f | sdel-l1-old-controller-hold | тот же тест, что выше | 6m37s |
| 201585a5 | sdel-l1-cancelled-stay-blocked | managed_job_intents::managed_retry_tests::an_intent_of_a_cancelled_done_or_blocked_task_is_never_leased | 6m29s |
| 5e05ab4d | sdel-l1-pending-intent-held | managed_job_intents::managed_retry_tests::a_change_hold_keeps_undispatched_tasks_and_pending_intents_away_from_the_controller | 7m37s |

## Итоги (исправленные)

- 12 executions / 12 cold compilations / 12 pods;
- 15 individual test executions (2+1+1+2+2+1+1+1+1+1+1+1);
- 11 distinct test identities;
- 4 повторных individual исполнения по identity (пары: change-class A/B — 2 теста ×2;
  adoption-held-change / task-hold-survives-release — 1 тест ×2; held-task-no-run / old-controller-hold —
  1 тест ×2);
- задача 5.1 и другие hold-инварианты не затронуты.

## Метрики времени (разделённые)

- общий suite: 23m34s;
- интервал acceptance executions (первый старт → последний финиш): 46m11s;
- сумма указанных длительностей холодных компиляций: 42m01s;
- общий календарный интервал (старт suite → финиш последнего acceptance): 72m14s;
- сумма длительностей acceptance executions: 45m54s (последовательные, совпадает с интервалом с
  точностью секунд между исполнениями);
- «около 36 минут» full agent/validate — цифра из предыдущего процесса SDEL; в stored records этого
  кандидата ей соответствует suite 23m34s плюс предшествующий отменённый запуск на промежуточном SHA
  (9e24be27, 18:05:34–18:07:51); заявка 36 минут из записей не воспроизводится — помечена unverified.

## Пересчёт потенциальной экономии (сопоставимые метрики)

- устраняемый объём при полном покрытии suite: все 12 acceptance executions (45m54s) и 12 холодных
  компиляций (42m01s внутри них);
- на сопоставимой метрике «сумма длительностей исполнений» (suite 23m34s + acceptance 45m54s =
  69m28s): верхняя оценка ~66%;
- на календарном интервале 72m14s: верхняя оценка ~64%;
- фактический эффект зависит от compatibility analysis и будет измерен в slice e (before/after);
  любая процентная оценка — верхняя граница, не гарантия.

## Uncertainty (сохранено)

- индивидуальные результаты общего suite: task-level TASK_RESULT подтверждён для всех 12 id,
  individual identity-строки не извлечены (лог усечён) — unknown;
- совместимость feature configuration suite/acceptance — unknown (образ/toolchain/profile совпадают);
- фактическое потребление CPU/memory — unknown (телеметрия через MCP недоступна; measurement gap).

Повторные дорогие Jobs для восстановления исторических метрик не запускались.
