# Adoption поздних merged amendments OpenSpec change

## Purpose

Материализовать актуальную полную версию OpenSpec change по проверенному Git snapshot позднего merged amendment, сохраняя точное одобрение его исходного conversational proposal и защиту от последующих изменений.

## Requirements

### Adoption использует подтверждённый source snapshot позднего amendment
<!-- id: REQ-MAR-017 -->

Система MUST сохранять исходное conversational approval на точной паре intent/spec SHA и проверять, что approved commit исходного proposal входит в его merge. Если тот же OpenSpec change позднее изменён через merged MR, который содержит полный файл `tasks.md`, система MUST учитывать этот MR как отдельный подтверждённый источник amendment и MUST использовать его merge snapshot для adoption задач вместо устаревшего approved commit исходного proposal. Система MUST проверять связь MR, merge commit и change path, а также совпадение сохранённого `tasks.md` с файлом на выбранном SHA. Если файл изменён после последнего подтверждённого snapshot, система MUST вернуть `source_out_of_sync` до нового merged amendment. Система MUST NOT создавать synthetic conversation approvals и MUST NOT удалять либо пересоздавать уже принятые задачи при выборе нового pin.

#### Сценарий: поздний merged amendment расширил tasks.md
- **WHEN** исходный proposal был одобрен и слит, а поздний MR с полным tasks.md этого change также слит
- **THEN** preview и adoption закрепляют подтверждённый snapshot позднего amendment
- **AND** исходный approved intent/spec и commit остаются записаны и проверяемы

#### Сценарий: post-merge правка после amendment
- **WHEN** сохранённый tasks.md отличается от файла на последнем подтверждённом amendment merge commit
- **THEN** preview возвращает source_out_of_sync до нового merged amendment

#### Сценарий: обновление pin сохраняет уже выполненные задачи
- **WHEN** новый pin содержит ранее принятый tasks.md плюс добавленные задачи
- **THEN** materialization добавляет новые строки без удаления статусов done и существующих связей
