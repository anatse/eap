## Purpose

Сделать доказательную приёмку независимой от количества обязательств: один совместимый workload
вместо повторных сборок, доверенные индивидуальные результаты вместо отдельных Jobs на сценарий,
детерминированная проекция результатов на obligations и согласованное объяснение Merge Gate.

## ADDED Requirements

### Requirement: Доверенный манифест результатов проверки
<!-- id: REQ-UVE-001 -->
Платформа MUST собирать результаты проверок только из версонируемого structured result manifest,
формируемого доверенным producer внутри контролируемой платформой execution boundary. Вывод
candidate-controlled кода, JSON-строка, TASK_RESULT success, exit code 0 или произвольная строка
`test … ok` MUST NOT считаться доверенным доказательством. Манифест MUST содержать schema version,
execution id, candidate SHA, фактическую конфигурацию, producer provenance и целостностную привязку
к execution record.

#### Scenario: Поддельный вывод кандидата
- **WHEN** тестируемый код печатает строки, имитирующие результаты тестов или манифест
- **THEN** платформа не создаёт из них trusted evidence
- **AND** evidence строится только из манифеста доверенного producer

### Requirement: Индивидуальная идентичность результата
<!-- id: REQ-UVE-002 -->
Каждый сохранённый результат MUST идентифицироваться парой execution ID и fully qualified test
identity с указанием package, test target, attempt, фактического статуса (passed/failed/ignored/
skipped), длительности и флага полноты сбора. Outcome MUST записываться как факт конкретной попытки
и не изменять идентичность попытки. Один execution MUST содержать множество результатов; один
результат MAY подтверждать несколько сценариев; один сценарий MAY требовать несколько результатов.

#### Scenario: Два сценария с одним тестом
- **WHEN** два acceptance scenarios привязаны к одному и тому же тесту
- **THEN** платформа сохраняет один результат попытки этого теста
- **AND** оба сценария ссылаются на него в своей проекции

### Requirement: Идентичность сборки и совместимость
<!-- id: REQ-UVE-003 -->
Платформа MUST вычислять build identity из repository, candidate SHA, toolchain, target, features,
build configuration и существенных параметров изоляции. Переиспользование результатов и объединение
проверок допустимы только при совпадении build identity; несовместимые конфигурации MUST NOT
объединяться.

#### Scenario: Несовместимые конфигурации
- **WHEN** требуемые проверки имеют различающиеся существенные параметры сборки
- **THEN** планировщик не объединяет их в один workload
- **AND** каждая несовместимая группа получает собственное исполнение

### Requirement: Идентичность workload и дедупликация исполнений
<!-- id: REQ-UVE-004 -->
Физическое исполнение MUST ключоваться по verification workload identity (candidate, набор
проверок, execution configuration). Scenario identity MUST NOT входить в ключ физического
исполнения или durable intent. Повтор запроса совместимой проверки MUST NOT создавать новое
исполнение при существующем planned/queued/running/succeeded исполнении.

#### Scenario: Повторный acceptance запрос того же теста
- **WHEN** acceptance scheduler запрашивает проверку теста, уже покрытого running общим suite
- **THEN** новый Job не создаётся
- **AND** obligation переходит в состояние running coverage

### Requirement: Единый планировщик проверок
<!-- id: REQ-UVE-005 -->
Перед запуском validation платформа MUST формировать единый план из standard checks, acceptance
obligations, verification bindings и уже существующих совместимых результатов, различая выполненные,
planned, queued, running, отсутствующие и несовместимые проверки. Планировщик MUST учитывать
частичное пересечение наборов проверок и группировать недостающие совместимые проверки в минимальное
число workloads с минимальным числом фаз компиляции. Expected coverage используется только для
планирования.

#### Scenario: Частичное пересечение
- **WHEN** часть требуемых тестов уже исполнена в совместимом контексте, а часть отсутствует
- **THEN** планировщик планирует только отсутствующие идентичности
- **AND** объединяет их в минимально необходимое число совместимых workloads

### Requirement: Переиспользование результатов общего suite
<!-- id: REQ-UVE-006 -->
Успешно исполненный в общем suite тест на том же exact candidate SHA в совместимой build identity
MUST использоваться как trusted результат для соответствующих obligations без отдельного запуска.
Дополнительные Jobs создаются только для недостающих или несовместимых проверок. Ноль дополнительных
acceptance pods достигается при полном покрытии suite, а не является безусловным требованием.

#### Scenario: Приёмка из общего suite
- **WHEN** общий validation suite успешно исполнил тест, к которому привязаны acceptance scenarios
- **THEN** acceptance evidence формируется из результата suite
- **AND** отдельный acceptance Job не запускается

### Requirement: Согласованное состояние исполнений
<!-- id: REQ-UVE-007 -->
Повторные и одновременные запросы совместимой проверки, рестарт контроллера и потеря ответа после
создания Job MUST обрабатываться через существующие durable intent, идемпотентность и reconciliation,
а не in-memory блокировки. Состояния planned, queued, running, succeeded, failed, cancelled,
timed_out, lost и unknown MUST различаться; операции с неизвестным исходом подлежат reconciliation,
а не слепому повтору.

#### Scenario: Рестарт контроллера
- **WHEN** контроллер перезапускается во время running совместимой проверки
- **THEN** после восстановления существует не более одного физического исполнения этой проверки

### Requirement: Детерминированная проекция acceptance evidence
<!-- id: REQ-UVE-008 -->
Acceptance evidence MUST формироваться детерминированно из достаточного набора trusted results с
сохранением canonical scenario identity, normative fingerprint, verification binding, exact
candidate SHA, фактической конфигурации, trusted producer и ссылок на individual results.
Историческая evidence MUST оставаться неизменной; переиспользование между различными candidate SHA
находится вне scope.

#### Scenario: Смена candidate
- **WHEN** candidate SHA изменяется
- **THEN** применимость результатов предыдущего кандидата прекращается
- **AND** исторические записи сохраняются неизменными

### Requirement: Запрет zero-test success
<!-- id: REQ-UVE-009 -->
Successful acceptance evidence MUST NOT формироваться, если исполнено ноль тестов, ожидаемый тест
не обнаружен, отфильтрован, ignored или skipped, тест failed, результат неполон, исполнение
cancelled или timed_out, либо provenance недействительна. Проверяется идентичность конкретного
ожидаемого теста, а не общее количество passed.

#### Scenario: Пустой прогон
- **WHEN** исполнение завершилось с exit code 0, но манифест не содержит ожидаемого test identity
- **THEN** successful evidence не создаётся
- **AND** obligation остаётся unsatisfied с объяснением причины

### Requirement: Обработка неудач, повторов и конфликтов
<!-- id: REQ-UVE-010 -->
Предыдущие failures MUST сохраняться и не скрываться. Повтор неуспешной проверки выполняется только
согласно разрешённой retry policy; произвольный успешный attempt без неё не создаёт evidence.
Конфликтующие результаты одной идентичности фиксируются все с указанием attempts, а acceptance
решается по policy, а не выбору удобного исхода.

#### Scenario: Flaky тест
- **WHEN** разрешённый retry исполняет упавший тест успешно
- **THEN** сохраняются и неудачный, и успешный результаты с их attempts
- **AND** evidence формируется только если retry policy это разрешает

### Requirement: Авторитетное объяснение Merge Gate
<!-- id: REQ-UVE-011 -->
Authoritative server Merge Gate MUST оценивать достаточность доказательств, а не количество
исполнений, и выдавать единое объяснение по obligations: satisfied, pending, running coverage,
missing, failed, stale, incompatible. MCP-интерфейс и server MUST выдавать согласованное состояние
(дефект 21dcc54c). Владелец не обязан вручную обнаруживать отсутствующие evidence.

#### Scenario: Несогласованность интерфейсов
- **WHEN** агент запрашивает состояние Merge Gate через MCP
- **THEN** перечень обязательств и их статусы совпадают с состоянием authoritative server

### Requirement: Отображение проверки в интерфейсе MR
<!-- id: REQ-UVE-012 -->
Существующий интерфейс MR MUST показывать validation executions, фактические результаты, покрытие
acceptance obligations, переиспользованные evidence, running и отсутствующие проверки, причины
дополнительных Jobs и предотвращённые дубликаты. Отдельный dashboard не создаётся.

#### Scenario: Видимость переиспользования
- **WHEN** acceptance evidence переиспользует результат общего suite
- **THEN** в MR отображается использованный результат и предотвращённый отдельный запуск
