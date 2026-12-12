# candidate-aware-merge-gate Specification

## ADDED Requirements

### Requirement: Stage B — обязательные acceptance-сценарии выполняются через реальный жизненный цикл платформы
<!-- id: REQ-CAG-010 -->
Источник: message:6

Capability MUST нести обязательные acceptance-сценарии (`acceptance: required`), каждый с исполняемым `verify:` (точный контекст declared task и конкретная команда). Команда MUST реально запускать заявленную проверку; успех без исполненных тестов (zero-tests) MUST NOT считаться acceptance. Один сценарий MUST проверять живой жизненный цикл: отдельный fixture-MR смержен обычным Merge Gate ДО acceptance-MR этой capability, и его реальные платформенные артефакты (fixture MR, merge status, evaluated SHA, acceptance records, authorization, provenance) MUST проверяться исполняемым verifier'ом на candidate-SHA acceptance-MR. Ни один MR MUST NOT требовать evidence собственного будущего merge. Снятие обязательства fixture-сценария MUST выполняться только person-only механизмом `authorize_required_scenario` при предъявленных координатах (candidate/target base/target branch/baseline); обычное одобрение MR недостаточно. Реальные SDEL-обязательства MUST NOT затрагиваться. Acceptance evidence для сценария живой фикстуры MUST поступать только из двух доверенных источников: (a) существующего repository validation execution; (b) platform-controlled server-side verification execution. Серверный источник MUST нести: зарегистрированный verifier, фиксированный check context, точный candidate SHA, идентифицируемые execution и producer, доказуемую связь с первичными артефактами, и результат, вычисленный сервером, а не переданный вызывающей стороной.

#### Scenario: Гейт оценивает candidate-снимок до merge
<!-- acceptance: required -->
- **WHEN** fixture-MR объявляет обязательный сценарий в своём head-SHA
- **THEN** гейт оценивает сценарий по pinned-снимку, а не по принятой проекции
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests::required_scenario_blockers_read_the_candidate_tree_at_the_pinned_head -->

#### Scenario: Отсутствие обязательного evidence держит блокер
<!-- acceptance: required -->
- **WHEN** обязательный сценарий нового change не имеет evidence на candidate-SHA
- **THEN** merge остаётся заблокированным
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests::a_new_change_cannot_remove_accepted_projection_obligations -->

#### Scenario: Чужой implementation SHA не подтверждает сценарий
<!-- acceptance: required -->
- **WHEN** evidence собран не на том SHA, что candidate
- **THEN** сценарий не passed
<!-- verify: context=ci/noop-evidence; command=cargo test --locked -p server checks_review_tests::the_declared_check_of_a_task_runs_on_its_base_and_its_log_decides_the_verdict -->

#### Scenario: Доверенное evidence на точном candidate-SHA принимается
<!-- acceptance: required -->
- **WHEN** implementation_sha == candidate_sha, identity/fingerprint/context совпадают, provenance доверенная, результат успешен
- **THEN** сценарий passed
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests::the_sdel_deadlock_scenario_resolves_through_the_ordinary_merge_gate -->

#### Scenario: Снятие без содержательной авторизации держит обязательство
<!-- acceptance: required -->
- **WHEN** candidate удаляет принятый обязательный сценарий без person-only авторизации его набора фактов
- **THEN** сценарий остаётся обязательным
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests::a_new_change_cannot_remove_accepted_projection_obligations -->

#### Scenario: Снятие с person-only авторизацией проходит штатно
<!-- acceptance: required -->
- **WHEN** Owner выполняет authorize_required_scenario при предъявленных обязательстве, canonical_scenario_id, operation, rationale и pinned-координатах
- **THEN** authorization несёт координаты и Merge Gate проходит штатно
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests::only_the_substantive_authorization_lifts_a_removed_obligation -->

#### Scenario: Смена pinned-координат инвалидирует авторизацию
<!-- acceptance: required -->
- **WHEN** head, target base или ветка сменились после выдачи authorization
- **THEN** прежний grant не снимает обязательство
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests::only_the_substantive_authorization_lifts_a_removed_obligation -->

#### Scenario: Прочие проверки Merge Gate сохраняются
<!-- acceptance: required -->
- **WHEN** candidate-aware оценка пройдена, но другая обязательная проверка упала
- **THEN** merge остаётся заблокированным
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests::the_candidate_gate_leaves_every_other_merge_gate_reason_in_place -->

#### Scenario: Живой fixture-MR проходит обычный Merge Gate до acceptance
<!-- acceptance: required -->
- **WHEN** fixture-MR смержен обычным гейтом, и verifier на candidate-SHA acceptance-MR читает его реальные артефакты
- **THEN** verifier возвращает passed; при отсутствии любого артефакта — fail
<!-- verify: context=cag-stage-b-live; command=POST /repos/{id}/merge-requests/{mr_id}/verify-live-fixture (registered verifier cag_stage_b.live_fixture) -->