## ADDED Requirements

### Requirement: Preview переноса собственной спеки в System
<!-- id: REQ-SCN-001 -->
Платформа MUST показывать read-only preview переноса собственной спецификации
репозитория-участника в его System. Preview MUST назвать capability, которых нет
в системной проекции; требования, которых нет в системной проекции, с признаком,
выделен ли уже их id в System; число совпавших требований; и коллизии — другой
текст требования при том же id и другие метаданные capability. Preview MUST NOT
писать ни в Git, ни в проекцию, ни выделять id.

#### Scenario: Участник со своей спекой видит, что переносить и что решать
- **WHEN** репозиторий не в роли `SPEC` имеет собственную `openspec/specs/`, и его System уже имеет системную проекцию
- **THEN** preview называет новые capability, совпавшие требования, требования без выделенного id и коллизии по общим id
- **AND** после вызова не меняются ни проекция, ни Git, ни счётчики id
<!-- acceptance: required -->
<!-- verify: context=ci/spec-consolidation; command=cargo test --locked -p server spec_consolidation -- --nocapture -->

#### Scenario: Репозиторий без собственной спеки
- **WHEN** у репозитория нет собственной проекции `openspec/specs/`
- **THEN** preview отвечает, что переносить нечего, а не выдумывает пустой план
