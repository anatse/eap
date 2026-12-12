# candidate-aware-merge-gate Specification

## ADDED Requirements

### Requirement: Живой fixture Stage B — два обязательных сценария, снимаемые только person-only авторизацией
<!-- id: REQ-CAG-012 -->
Источник: file:openspec/changes/cag-stage-b-acceptance/specs/candidate-aware-merge-gate/spec.md, requirement:REQ-CAG-010

Этот change — живая фикстура Stage B: amendment seed-MR. Сценарий «Обязательство фикстуры держится без авторизации» снят person-only `authorize_required_scenario` по решению владельца (B3); сценарий «Обязательство фикстуры остаётся обязательным на amendment» сохраняется обязательным и требует доверенное acceptance evidence на точном SHA этого amendment-MR. Реальные SDEL-обязательства не затрагиваются.

#### Scenario: Обязательство фикстуры остаётся обязательным на amendment
<!-- acceptance: required -->
<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests:: -->
- **WHEN** amendment-MR оставляет этот сценарий обязательным
- **THEN** merge требует доверенное acceptance evidence на точном head SHA amendment-MR
