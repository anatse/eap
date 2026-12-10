# Stage B design

D1. Одно новое требование REQ-CAG-010 (выделен живым аллокатором после ремонта 42cdf447; 009 легально пропущен). Источник требования и Owner-GO — message:6 данной сессии (решение §4 + текст REQ-CAG-008).

D2. Verify-модель (B2): каждый сценарий несёт verify из двух полей — контекст (.platform/tasks.yaml task id) и точная команда. Ни один сценарий не объявляется без команды, реально запускающей тест; zero-tests не acceptance.

D3. Маппинг 8 автоматических сценариев (все тесты существуют в Stage A, фильтры проверены по apps/server/src/tests/cag_gate_tests.rs и checks_review_tests.rs):
- candidate snapshot → cag_gate_tests::required_scenario_blockers_read_the_candidate_tree_at_the_pinned_head
- missing evidence / удержание обязательства → cag_gate_tests::a_new_change_cannot_remove_accepted_projection_obligations
- mismatched implementation SHA / forged evidence → checks_review_tests::the_declared_check_of_a_task_runs_on_its_base_and_its_log_decides_the_verdict
- trusted exact-SHA evidence → тот же тест (positive-ветка: green на attempt base) + cag_gate_tests::the_sdel_deadlock_scenario_resolves_through_the_ordinary_merge_gate
- unauthorized removal → cag_gate_tests::a_new_change_cannot_remove_accepted_projection_obligations
- authorized removal (B3) → cag_gate_tests::only_the_substantive_authorization_lifts_a_removed_obligation
- invalidation pinned coordinates → тот же тест (stale_grant ветка, строка 542)
- unrelated gates → cag_gate_tests::the_candidate_gate_leaves_every_other_merge_gate_reason_in_place

D4. Live-сценарий (B1): fixture-change (отдельный slug) → его MR через обычный гейт (включая живую person-only авторизацию снятия) → merge. Acceptance-MR Stage B подаётся ПОСЛЕ merge fixture и несёт verifier: исполняемая команда читает платформенные артефакты fixture (MR id, merge status, evaluated SHA, acceptance records, authorization record, provenance) через MCP/REST на SHA Stage B. Ни один MR не требует evidence собственного будущего merge. Архивация Stage B — отдельный последующий milestone.

D5. SDEL: fixture живёт в собственном slug; реальные SDEL-обязательства не декларируются и не снимаются. MR 9d4780e8 не упоминается и не меняется.

D6. Fail-closed наследуется: verifier live-сценария при отсутствии любого из артефактов возвращает fail (не passed).

D7. Adoption: только после Owner review proposal; release исполнения — через существующий Execution Control UI (без нового UI).