# demo Specification

## Purpose

Fixture: the same change delta after an accepted amendment. The amendment adds one scenario with
a `verify:` binding and does not touch `tasks.md` -- the shape the SDEL L2 amendment had.

## ADDED Requirements

### Requirement: Первое требование
<!-- id: REQ-D-001 -->
Система MUST делать первое.

#### Scenario: Есть проверка
- **WHEN** a
- **THEN** b
<!-- verify: context=ci/unit; command=cargo test -p spec -->

#### Scenario: Новая проверка
- **WHEN** a2
- **THEN** b2
<!-- verify: context=ci/unit; command=cargo test -p spec -->
