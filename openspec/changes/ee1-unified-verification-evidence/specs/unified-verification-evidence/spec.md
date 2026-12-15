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

Граница доверия MUST быть описана честно и проверена threat model: подделка test events, изменение
манифеста, доступ кандидата к producer credentials, подмена completeness, подмена фактической
конфигурации и подмена expected test identity. Наличие sidecar, JSON и хеша манифеста само по себе
безопасность не доказывает. Кандидат в одном процессе с in-process test harness не может быть
полностью изолирован от потока событий harness; поэтому платформа MUST перекрёстно проверять
манифест по независимому платформенному перечислению ожидаемых test identities и счётчиков
(например, `rustc --test` / `--list`), а producer credentials MUST быть недоступны кандидату.
Гарантии, которые фактический Rust test harness не обеспечивает, MUST NOT заявляться; при
недостижимости надёжной границы выбранным методом применяется минимальная безопасная альтернатива —
платформенная верификация полноты и идентичностей поверх манифеста.

#### Scenario: Поддельный вывод кандидата
- **WHEN** тестируемый код печатает строки, имитирующие результаты тестов или манифест
- **THEN** платформа не создаёт из них trusted evidence
- **AND** evidence строится только из манифеста доверенного producer, сверенного с платформенным перечислением ожидаемых тестов

### Requirement: Индивидуальная идентичность результата
<!-- id: REQ-UVE-002 -->
Каждый сохранённый результат MUST идентифицироваться парой execution ID и fully qualified test
identity с указанием package, test target, attempt, фактического статуса (passed/failed/ignored/
skipped), длительности и флага полноты сбора. Уникальный ключ попытки MUST состоять из execution ID,
test identity и attempt; outcome является свойством результата попытки и в ключ попытки не входит.
Один execution MUST содержать множество результатов; один результат MAY подтверждать несколько
сценариев; один сценарий MAY требовать несколько результатов.

#### Scenario: Два сценария с одним тестом
- **WHEN** два acceptance scenarios привязаны к одному и тому же тесту
- **THEN** платформа сохраняет один результат попытки этого теста
- **AND** оба сценария ссылаются на него в своей проекции

### Requirement: Идентичность сборки и совместимость
<!-- id: REQ-UVE-003 -->
Платформа MUST вычислять build identity из repository, candidate SHA, toolchain, target, features,
build configuration и существенных параметров изоляции. Платформа MUST разделять build
compatibility и verification execution compatibility: последние учитывают фактическую execution
configuration, используемые service fixtures, существенные параметры environment, isolation и
verification policy. Совпадение build identity и test identity само по себе не доказывает
совместимость результатов проверок. Переиспользование результатов и объединение проверок допустимы
только при совместимости обоих уровней; несовместимые verification executions MUST NOT объединяться.
Совместимые собранные binaries MAY использоваться несовместимыми verification executions без
необоснованного повторения компиляции, если это безопасно.

#### Scenario: Несовместимые конфигурации
- **WHEN** требуемые проверки имеют различающиеся существенные параметры сборки или execution окружения
- **THEN** планировщик не объединяет их в один workload
- **AND** каждая несовместимая группа получает собственное исполнение

#### Scenario: Общая сборка для несовместимых исполнений
- **WHEN** проверки совместимы по build identity, но различаются существенными параметрами исполнения
- **THEN** тестовые binaries собираются один раз
- **AND** каждая verification execution исполняется в собственной совместимой конфигурации

### Requirement: Идентичность workload и дедупликация исполнений
<!-- id: REQ-UVE-004 -->
Физическое исполнение MUST ключоваться по verification workload identity (candidate, набор
проверок, execution configuration). Scenario identity MUST NOT входить в ключ физического
исполнения или durable intent. Повтор запроса совместимой проверки MUST NOT создавать новое
исполнение при существующем planned/queued/running/succeeded исполнении.

Дедупликация MUST учитывать пересечение отдельных verification identities, а не только равенство
workload keys: при одновременных запросах workloads с частично совпадающими наборами тестов уже
зарезервированные identities не планируются повторно. Резервирование покрытия MUST быть атомарным и
durable (durable ownership с lease), переживать рестарт контроллера, потерю исполнения и истечение
lease; reconciliation обрабатывает lost execution и разрешённые retries. Конкретный механизм
выбирается на основании существующей архитектуры durable intents.

#### Scenario: Повторный acceptance запрос того же теста
- **WHEN** acceptance scheduler запрашивает проверку теста, уже покрытого running общим suite
- **THEN** новый Job не создаётся
- **AND** obligation переходит в состояние running coverage

#### Scenario: Частично пересекающиеся одновременные запросы
- **WHEN** concurrently запрашиваются workload A с тестами T1,T2,T3 и workload B с тестами T2,T3,T4
  при совместимых конфигурациях
- **THEN** T2 и T3 резервируются атомарно за одним исполнением и не планируются повторно
- **AND** после рестарта контроллера резервирование сохраняется и восстанавливается reconciliation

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
Успешно исполненный в общем suite тест на том же exact candidate SHA при совместимости build и
verification execution MUST использоваться как trusted результат для соответствующих obligations без
отдельного запуска. Дополнительные Jobs создаются только для недостающих или несовместимых проверок.
Ноль дополнительных acceptance pods достигается при полном покрытии suite, а не является безусловным
требованием.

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
Конфликтующие результаты одной test identity MUST обнаруживаться и обрабатываться fail-closed: они
не создают двух независимых успешных записей; acceptance решается по policy, а не выбором удобного
исхода.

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
