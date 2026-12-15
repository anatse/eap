# EE-0 Baseline: duplicate execution matrix, MR 02f263d1 (candidate 7aaa683a)

Источники: validation execution records и полные логи подов (get_validation_execution), 2026-12-13.

## Условия

- Общий suite: execution 208c9781, 18:07:51–18:31:25 (~23.5 мин), sha 7aaa683a, runner local.
- 12 acceptance executions 18:33:54–19:20:05, строго последовательные, все succeeded.
- Каждый acceptance execution: свежий pod, fresh git checkout, инициализация PostgreSQL,
  полная холодная компиляция workspace (1m09s–7m37s), 1–2 individual теста.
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

## Итоги

12 executions / 12 cold compilations / 12 pods / 18 individual runs / 9 distinct identities.
Три пары сценариев имеют одинаковый test binding (A/B, adoption-held/task-hold, held-task/old-controller).
Задача 5.1 и другие hold-инварианты не затронуты.

## Uncertainty (сохранено)

- индивидуальные результаты общего suite: task-level TASK_RESULT подтверждён для всех 12 id,
  individual identity-строки не извлечены (лог усечён) — unknown;
- совместимость feature configuration suite/acceptance — unknown (образ/toolchain/profile совпадают);
- фактическое потребление CPU/memory — unknown (телеметрия через MCP недоступна; measurement gap);
- ~54% экономии — верхняя оценка до compatibility analysis.

Повторные дорогие Jobs для восстановления исторических метрик не запускались.
