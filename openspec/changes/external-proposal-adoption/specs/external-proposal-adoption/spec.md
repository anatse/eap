# Внешние OpenSpec changes: adoption по merged MR

## Purpose

Разрешить материализовать задачи внешне авторских OpenSpec changes по доказанному merge-коммиту, сохраняя conversational approval для изменений, созданных из внутреннего intent/spec диалога.

## Requirements

### Adoption внешнего change по provenance merged MR
<!-- id: REQ-MAR-017 -->

Система MUST определять наличие внутреннего intent/spec provenance до применения правила conversational approval. Если change создан из внутреннего разговора, система MUST требовать одобрение точной пары intent/spec SHA и проверять, что approved commit входит в merge. Если change пришёл из внешнего proposal MR и внутреннего conversation provenance нет, система MUST проверять, что связанный MR слит и что его merge commit содержит change; система MUST использовать версию `tasks.md` на этом merge commit как pin для adoption. Если текущий сохранённый `tasks.md` не совпадает с версией на merge commit, система MUST вернуть `source_out_of_sync`; последующая правка внешнего change требует нового merged MR. Система MUST NOT создавать фиктивные conversation approvals для внешнего change.

#### Сценарий: внешний merged change без внутреннего диалога
- **WHEN** OpenSpec change привязан к merged MR, его merge commit содержит change, и у change нет внутренней intent/spec provenance
- **THEN** preview и adoption используют tasks.md на merge commit без отдельного conversational approval
- **AND** identity называет внешний MR и merge commit

#### Сценарий: внутренний change сохраняет approval fence
- **WHEN** OpenSpec change имеет внутреннюю intent/spec provenance
- **THEN** adoption требует approval точной пары SHA и проверяет включение approved commit в merge

#### Сценарий: change изменён после внешнего merge
- **WHEN** сохранённый tasks.md отличается от версии на подтверждённом merge commit
- **THEN** preview возвращает source_out_of_sync до нового merged MR
