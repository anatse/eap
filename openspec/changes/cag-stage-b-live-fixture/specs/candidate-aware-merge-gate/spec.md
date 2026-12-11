# candidate-aware-merge-gate Specification

## ADDED Requirements

### Requirement: Живой fixture Stage B — два обязательных сценария, снимаемые только person-only авторизацией
<!-- id: REQ-CAG-012 -->
Источник: file:openspec/changes/cag-stage-b-acceptance/specs/candidate-aware-merge-gate/spec.md, requirement:REQ-CAG-010

Этот change — живая фикстура Stage B: объявляет два обязательных сценария (`acceptance: required`) и затем снимается отдельным amendment-MR через person-only `authorize_required_scenario`: первый сценарий снимается авторизацией, второй остаётся обязательным и требует доверенное acceptance evidence на точном SHA amendment-MR. Реальные SDEL-обязательства не затрагиваются.

#### Scenario: Обязательство фикстуры держится без авторизации
<!-- acceptance: required -->
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests:: -->
- **WHEN** candidate сохраняет сценарий фикстуры обязательным без evidence
- **THEN** merge заблокирован до исполнения verify

#### Scenario: Обязательство фикстуры остаётся обязательным на amendment
<!-- acceptance: required -->
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests:: -->
- **WHEN** amendment-MR оставляет этот сценарий обязательным
- **THEN** merge требует доверенное acceptance evidence на точном head SHA amendment-MR
