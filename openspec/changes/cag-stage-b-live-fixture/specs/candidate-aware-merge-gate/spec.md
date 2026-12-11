# candidate-aware-merge-gate Specification

## ADDED Requirements

### Requirement: Живой fixture Stage B — обязательство, снимаемое только person-only авторизацией
<!-- id: REQ-CAG-012 -->
Источник: file:openspec/changes/cag-stage-b-acceptance/specs/candidate-aware-merge-gate/spec.md, requirement:REQ-CAG-010

Этот change — живая фикстура Stage B: объявляет одно обязательство (`acceptance: required`) и затем снимается отдельным amendment-MR через person-only `authorize_required_scenario`. Реальные SDEL-обязательства не затрагиваются.

#### Scenario: Обязательство фикстуры держится без авторизации
- **WHEN** candidate сохраняет сценарий фикстуры обязательным без evidence
- **THEN** merge заблокирован до исполнения verify
- verify: cargo test --locked -p server cag_gate_tests:: (context: cag-gate-suite)
