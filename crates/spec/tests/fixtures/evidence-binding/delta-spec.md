# demo Specification

## Purpose

Fixture: the delta of a change.

## ADDED Requirements

### Requirement: Первое требование
<!-- id: REQ-D-001 -->
Система MUST делать первое.

#### Scenario: Есть проверка
- **WHEN** a
- **THEN** b
<!-- verify: context=ci/unit; command=cargo test -p spec -->

#### Scenario: Без проверки
- **WHEN** c
- **THEN** d

### Requirement: Второе требование
<!-- id: REQ-D-002 -->
Система MUST делать второе.

#### Scenario: Контекст без задачи
- **WHEN** e
- **THEN** f
<!-- acceptance: required -->
<!-- verify: context=ci/missing -->

#### Scenario: Неоднозначный контекст
- **WHEN** g
- **THEN** h
<!-- acceptance: required -->
<!-- verify: context=ci/dup -->

#### Scenario: Необязательный без задачи
- **WHEN** i
- **THEN** j
<!-- verify: context=ci/optional-missing -->
