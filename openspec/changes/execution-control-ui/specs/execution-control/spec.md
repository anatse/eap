# execution-control Specification

## Purpose

Чтобы владелец мог видеть достоверный execution state принятого change и каждой adopted задачи и снимать/ставить
execution hold из нормального Web UI, не формируя ручные REST-запросы, — не дублируя нормативную семантику
hold/release и eligibility.

## ADDED Requirements

### Requirement: Владелец управляет исполнением change из Web UI над durable execution state
<!-- id: REQ-ECU-001 -->
Платформа MUST показывать в change view и Web UI достоверный execution state принятого change и каждой adopted задачи
(`held`/`released` и effective state) вместе с действующими блокерами и доступным Owner Action, и MUST позволять
авторизованному человеку выполнять change-level и task-level execution hold/release поверх durable-состояния
REQ-SDEL-004/005. Авторизация MUST оставаться person-only; agent-токен MUST получать отказ. Change release MUST NOT
снимать task-specific hold; task release MUST NOT обходить change-level hold. Frontend MUST NOT пересчитывать
eligibility и MUST NOT показывать неизвестное состояние как выполнимое.

Источник: requirement:REQ-SDEL-004, requirement:REQ-SDEL-005, requirement:REQ-SDEL-010, file:apps/server/src/agent_tasks.rs, file:apps/server/src/change_view.rs

#### Scenario: Held change показывает причину и действие
- **WHEN** принятый change удерживается execution hold
- **THEN** change view и Execution Control показывают held, причину hold, действующие блокеры и доступное действие владельца

#### Scenario: Авторизованный человек снимает change hold
- **WHEN** авторизованный человек выполняет change-level execution release
- **THEN** состояние становится released, а UI после перечитывания показывает актуальные состояние и блокеры

#### Scenario: Agent-токен не получает права hold/release
- **WHEN** change-level или task-level hold/release выполняет agent-токен
- **THEN** платформа отвечает отказом, а состояние не меняется

#### Scenario: Task hold переживает change release
- **WHEN** change released, а задача имеет собственный task-level hold
- **THEN** effective state задачи остаётся held до отдельного task release

#### Scenario: Task release не обходит change hold
- **WHEN** change удерживается hold, а для задачи выполняется task release
- **THEN** effective state задачи остаётся held из-за change-level hold

#### Scenario: Зависимости продолжают блокировать
- **WHEN** задача released, но её зависимости не завершены
- **THEN** задача остаётся blocked (dependencies), а UI показывает это, не считая её выполнимой

#### Scenario: Ошибка API не даёт ложного released
- **WHEN** действие завершилось ошибкой (403, конфликт состояния или сеть)
- **THEN** UI не показывает released и отражает фактическое состояние
