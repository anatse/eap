# candidate-aware-merge-gate Specification

## ADDED Requirements

### Requirement: Stage B — обязательные acceptance-сценарии выполняются через реальный жизненный цикл платформы
<!-- id: REQ-CAG-010 -->
Источник: message:6

Capability MUST нести обязательные acceptance-сценарии (`acceptance: required`), каждый с исполняемым `verify:` (точный контекст declared task и конкретная команда). Команда MUST реально запускать заявленную проверку; успех без исполненных тестов (zero-tests) MUST NOT считаться acceptance. Один сценарий MUST проверять живой жизненный цикл: отдельный fixture-MR смержен обычным Merge Gate ДО acceptance-MR этой capability, и его реальные платформенные артефакты (fixture MR, merge status, evaluated SHA, acceptance records, authorization, provenance) MUST проверяться исполняемым verifier'ом на candidate-SHA acceptance-MR. Ни один MR MUST NOT требовать evidence собственного будущего merge. Снятие обязательства fixture-сценария MUST выполняться только person-only механизмом `authorize_required_scenario` при предъявленных координатах (candidate/target base/target branch/baseline); обычное одобрение MR недостаточно. Реальные SDEL-обязательства MUST NOT затрагиваться. Acceptance evidence для сценария живой фикстуры MUST поступать только из двух доверенных источников: (a) существующего repository validation execution; (b) platform-controlled server-side verification execution. Серверный источник MUST нести: зарегистрированный verifier, фиксированный check context, точный candidate SHA, идентифицируемые execution и producer, доказуемую связь с первичными артефактами, и результат, вычисленный сервером, а не переданный вызывающей стороной.

#### Scenario: Гейт оценивает candidate-снимок до merge
- **WHEN** fixture-MR объявляет обязательный сценарий в своём head-SHA
- **THEN** гейт оценивает сценарий по pinned-снимку, а не по принятой проекции
- verify: cargo test --locked -p server cag_gate_tests::required_scenario_blockers_read_the_candidate_tree_at_the_pinned_head (context: cag-gate-suite)

#### Scenario: Отсутствие обязательного evidence держит блокер
- **WHEN** обязательный сценарий нового change не имеет evidence на candidate-SHA
- **THEN** merge остаётся заблокированным
- verify: cargo test --locked -p server cag_gate_tests::a_new_change_cannot_remove_accepted_projection_obligations (context: cag-gate-suite)

#### Scenario: Чужой implementation SHA не подтверждает сценарий
- **WHEN** evidence собран не на том SHA, что candidate
- **THEN** сценарий не passed
- verify: cargo test --locked -p server checks_review_tests::the_declared_check_of_a_task_runs_on_its_base_and_its_log_decides_the_verdict (context: noop-evidence)

#### Scenario: Доверенное evidence на точном candidate-SHA принимается
- **WHEN** implementation_sha == candidate_sha, identity/fingerprint/context совпадают, provenance доверенная, результат успешен
- **THEN** сценарий passed
- verify: cargo test --locked -p server cag_gate_tests::the_sdel_deadlock_scenario_resolves_through_the_ordinary_merge_gate (context: cag-gate-suite)

#### Scenario: Снятие без содержательной авторизации держит обязательство
- **WHEN** candidate удаляет принятый обязательный сценарий без person-only авторизации его набора фактов
- **THEN** сценарий остаётся обязательным
- verify: cargo test --locked -p server cag_gate_tests::a_new_change_cannot_remove_accepted_projection_obligations (context: cag-gate-suite)

#### Scenario: Снятие с person-only авторизацией проходит штатно
- **WHEN** Owner выполняет authorize_required_scenario при предъявленных обязательстве, canonical_scenario_id, operation, rationale и pinned-координатах
- **THEN** authorization несёт координаты и Merge Gate проходит штатно
- verify: cargo test --locked -p server cag_gate_tests::only_the_substantive_authorization_lifts_a_removed_obligation (context: cag-gate-suite)

#### Scenario: Смена pinned-координат инвалидирует авторизацию
- **WHEN** head, target base или ветка сменились после выдачи authorization
- **THEN** прежний grant не снимает обязательство
- verify: cargo test --locked -p server cag_gate_tests::only_the_substantive_authorization_lifts_a_removed_obligation (context: cag-gate-suite)

#### Scenario: Прочие проверки Merge Gate сохраняются
- **WHEN** candidate-aware оценка пройдена, но другая обязательная проверка упала
- **THEN** merge остаётся заблокированным
- verify: cargo test --locked -p server cag_gate_tests::the_candidate_gate_leaves_every_other_merge_gate_reason_in_place (context: cag-gate-suite)

#### Scenario: Живой fixture-MR проходит обычный Merge Gate до acceptance
- **WHEN** fixture-MR смержен обычным гейтом, и verifier на candidate-SHA acceptance-MR читает его реальные артефакты
- **THEN** verifier возвращает passed; при отсутствии любого артефакта — fail
- verify: cargo test --locked -p server cag_stage_b::live_fixture_verifier (context: cag-stage-b-live; verifier добавляется задачей 2.2 и проверяет merged fixture MR, merge status, evaluated SHA, acceptance records, authorization record и provenance; fail-closed при отсутствии любого артефакта)