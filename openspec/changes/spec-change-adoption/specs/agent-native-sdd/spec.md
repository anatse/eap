## ADDED Requirements

### Requirement: Change из внутреннего intent/spec диалога требует одобрения человеком точной версии
<!-- id: REQ-ADP-001 -->
Для change'а, созданного из внутреннего intent/spec диалога, платформа MUST требовать предварительного одобрения человеком точной версии (пара `intent_sha`/`spec_sha`) до запуска процесса; одобрение MUST засчитываться только при `approved_kind='human'`, а approval, записанный агентом или запуском, владеющим беседой, MUST NOT открывать запуск.
Источник: message:1, file:db/changelogs/0231-conversation-approval-kind.sql

#### Scenario: Запуск на точной версии ждёт одобрения человека
- **WHEN** change создан из внутреннего intent/spec диалога и человек ещё не одобрил точную версию
- **THEN** платформа не запускает процесс на этой версии
- **AND** одобрением считается только запись `intent_sha`/`spec_sha` с `approved_kind='human'`

#### Scenario: Одобрение агента не открывает запуск
- **WHEN** approval для версии диалога записан не человеком (`approved_kind` ≠ `human`)
- **THEN** запуск процесса отклоняется, как если бы одобрения не было

### Requirement: Внешний change не требует искусственного диалога и его approval
<!-- id: REQ-ADP-002 -->
Если change поступил без внутреннего intent/spec диалога, платформа MUST NOT создавать диалог искусственно и MUST NOT требовать его approval; источником подтверждения MUST считаться актуальный proposal/spec, принятый человеком через review и merge MR.
Источник: message:1, file:db/changelogs/0186-product-process-git-discovery-start.sql

#### Scenario: Внешний change принимается по слитому MR без беседы
- **WHEN** external change пришёл без внутреннего диалога и его proposal/spec принят человеком через review и merge MR
- **THEN** adoption проходит без создания `conversation_session` и без approval беседы

#### Scenario: Нет принятого человеком proposal/spec — нет adoption
- **WHEN** external change пришёл без внутреннего диалога, но proposal/spec ещё не принят через review и merge MR
- **THEN** adoption отклоняется
- **AND** платформа не заводит synthetic диалог, чтобы «подтвердить» change

### Requirement: Source pin внешнего change указывает на принятый человеком коммит
<!-- id: REQ-ADP-003 -->
Для внешнего change платформа MUST выбирать source pin как коммит, принятый человеком через review и merge MR (слитый proposal/spec или `approved_proposal_commit_sha`), и MUST NOT подставлять синтетический либо произвольный (например, tip default-ветки) коммит; при неразрешимом или неоднозначном pin adoption MUST отказать.
Источник: message:1, file:db/changelogs/0186-product-process-git-discovery-start.sql

#### Scenario: Pin фиксирует принятый коммит
- **WHEN** external change принят через merge MR и adoption выбирает source pin
- **THEN** pin равен коммиту, принятому человеком (merge MR / `approved_proposal_commit_sha`)
- **AND** тот же pin виден в записи adoption

#### Scenario: Неразрешимый pin — отказ, а не догадка
- **WHEN** для external change нельзя однозначно определить принятый человеком коммит
- **THEN** adoption отклоняется с явной причиной
- **AND** платформа не подставляет tip default-ветки и не генерирует синтетический коммит

### Requirement: Adoption внешнего change проверяет актуальный tasks.md на закреплённой версии
<!-- id: REQ-ADP-004 -->
Перед materialize задач для внешнего change платформа MUST читать фактический `tasks.md` на выбранной source-pin версии и сверять исходную checklist и содержимое задач с материализуемыми; при расхождении adoption MUST отказать, а проверка MUST NOT ослаблять контроль изменений после merge (review/merge MR и приёмка человека остаются обязательными).
Источник: message:1, file:crates/spec/src/adoption_binding.rs

#### Scenario: Расхождение tasks.md на pin — отказ
- **WHEN** фактический `tasks.md` на source pin не совпадает с исходной checklist/содержанием задач, которые предполагается материализовать
- **THEN** adoption отклоняется с указанием расхождения

#### Scenario: Совпадение на pin не ослабляет контроль после merge
- **WHEN** `tasks.md` на source pin совпадает и adoption материализует задачи
- **THEN** задачи создаются, сохраняя исходную checklist
- **AND** обязательность review, merge MR и приёмки человека не снимается проверкой
