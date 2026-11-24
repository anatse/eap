## MODIFIED Requirements

### Requirement: Строка без привязки
<!-- id: REQ-TRB-003 -->
В change'е с одним репозиторием в scope строка без привязки MUST идти в этот репозиторий. В change'е с несколькими репозиториями строка без привязки MUST отвергаться `adopt` по фактическому `scope.yaml`, а ответ MUST перечислять номера таких строк. Отказ `adopt` MUST происходить до создания любой задачи change'а. Проверка при записи proposal'а MUST применять те же правила к scope, который proposal объявляет: `submit_proposal` MAY принять список репозиториев системы, и в change'е с несколькими объявленными репозиториями строка без привязки MUST отвергаться при записи с номером строки. Proposal без списка объявляет один репозиторий, где строка без привязки допустима.

#### Scenario: Один репозиторий
- **WHEN** в scope один репозиторий, а строки без привязки
- **THEN** все задачи созданы в нём, как до этого change'а

#### Scenario: Несколько репозиториев без привязки
- **WHEN** в scope два репозитория, а строка 1.2 без привязки
- **THEN** `adopt` отказывает, называет 1.2 и не создаёт ни одной задачи

#### Scenario: Proposal объявляет несколько репозиториев
- **WHEN** агент записывает proposal со scope из двух репозиториев системы, а строка 1.2 без привязки
- **THEN** проверка при записи proposal'а отвергает строку 1.2, называет её номер и не пишет proposal
<!-- acceptance: required -->
<!-- verify: context=ci/proposal-declared-scope; command=cargo test --locked -p server proposals_tests::a_multi_repository_proposal_refuses_a_line_without_its_repository_binding -- --nocapture -->

## ADDED Requirements

### Requirement: Одобренный scope — граница adoption
<!-- id: REQ-TRB-006 -->
Принятие MUST NOT выходить за scope, одобренный в proposal. Preview и apply MUST читать `scope.yaml` закреплённого коммита и сравнивать его состав и порядок с импортированным change'ем. Расхождение MUST сообщаться блокером `scope_out_of_sync`, называющим добавленные и убранные после одобрения репозитории. Репозиторий, не названный в закреплённом `scope.yaml`, MUST NOT приниматься, даже если импортированный change его содержит: отказ MUST называть `repository_outside_approved_scope` и происходить до создания любой задачи.

#### Scenario: Scope расширен после одобрения
- **WHEN** после одобрения в `scope.yaml` добавили репозиторий, и импорт его уже знает
- **THEN** preview сообщает `scope_out_of_sync` и называет добавленный репозиторий, а apply отказывает и не создаёт задач

#### Scenario: Репозиторий вне одобренного scope
- **WHEN** импортированный scope содержит репозиторий, которого нет в `scope.yaml` закреплённого коммита
- **THEN** preview сообщает `repository_outside_approved_scope`, а apply отказывает и не создаёт задач
