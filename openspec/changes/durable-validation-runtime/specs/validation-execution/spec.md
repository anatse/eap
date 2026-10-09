## Purpose

Сделать изолированную проверку репозиторных артефактов наблюдаемым долговечным исполнением с пригодным тестовым runtime, независимо от длительности одного MCP-вызова.

## ADDED Requirements

### Requirement: Долговечная идентичность проверки
<!-- id: REQ-VAL-001 -->
Платформа MUST сохранять validation execution до запуска внешнего runner, включая repo, subject/Run trace, immutable SHA, manifest и idempotency key. Повтор одинакового запроса MUST возвращать существующий execution; конфликт manifest MUST отклоняться. Потеря MCP-клиента MUST NOT прерывать или дублировать исполнение.

#### Scenario: Повтор после потери ответа запуска
- **WHEN** клиент повторяет start с тем же ключом и manifest после разрыва соединения
- **THEN** возвращается прежний execution ID
- **AND** существует не более одного внешнего Job этого execution

### Requirement: Чтение стадий и сохранённых логов
<!-- id: REQ-VAL-002 -->
MCP, REST и UI MUST предоставлять авторизованное чтение execution, стадии/текущей task, времени и bounded маскированных логов во время работы и после terminal. Клиентский timeout MUST NOT отображаться как terminal failure Job. Aggregate/per-task Check Runs MUST сохранять текущие contexts и acceptance trace.

#### Scenario: Сборка дольше ожидания клиента
- **WHEN** Job продолжает сборку дольше 300 секунд и клиент прекращает ожидание
- **THEN** тот же execution остаётся доступен через MCP и UI как выполняющийся
- **AND** его terminal результат и логи доступны после удаления Pod

#### Scenario: Запрос другого принципала
- **WHEN** принципал без разрешения читает execution или логи
- **THEN** платформа отклоняет чтение без раскрытия Job identity, данных и секретов

### Requirement: Изолированные тестовые сервисы и preflight
<!-- id: REQ-VAL-003 -->
Репозиторная task MAY объявлять имена разрешённых операторских тестовых service profiles. Runner MUST запускать их в изоляции от рабочего runtime, проверять readiness и необходимые extensions до сборки, передавать согласованные адреса task и убирать сервисы после любого terminal. Неизвестный профиль или unsupported runner MUST отклоняться до внешнего side effect.

#### Scenario: Реальный DB тест
- **WHEN** выбранная task объявляет postgres-vector
- **THEN** TEST_PG_MAINTENANCE_URL указывает на disposable Postgres с vector/ltree
- **AND** test-support создаёт новую БД, применяет настоящие миграции и исполняет проверяемый server artifact

#### Scenario: БД не готова
- **WHEN** disposable Postgres не проходит readiness в разрешённый срок
- **THEN** execution завершается infrastructure failure на стадии service_preflight до cargo compile
- **AND** test failure и behavioral red не заявляются

### Requirement: Deadline, отмена, восстановление и квота
<!-- id: REQ-VAL-004 -->
Платформа MUST применять deadline к внешнему execution, обеспечивать авторизованную идемпотентную отмену и восстанавливать активные executions после restart по сохранённой Job identity. Квота MUST резервироваться долговечно до side effect и освобождаться только по подтверждённому terminal transition. Повторный reconciler MUST NOT создавать дубликат Job или изменять terminal result.

#### Scenario: Restart после потерянного ответа create
- **WHEN** сервер перезапущен после создания Job, но до получения подтверждения
- **THEN** reconciler связывает record с существующим Job
- **AND** второй Job не создаётся и quota остаётся занятой до terminal

#### Scenario: Deadline и отмена
- **WHEN** execution достигает deadline или владелец отменяет его
- **THEN** подтверждается остановка принадлежащего ему Job, сохраняются bounded diagnostics и различимый terminal outcome
- **AND** тестовые сервисы убраны и quota освобождена ровно один раз

### Requirement: Совместимость синхронных проверок
<!-- id: REQ-VAL-005 -->
validate_proposed_change, run_required_acceptance и существующие MR проверочные contexts MUST работать через общий execution lifecycle без нарушения их текущих результатов и trace. Failed rework MUST создаваться только по настоящему failure исполнителя. Operator settings MUST NOT позволять repository task обходить image/risk/permission policy.

#### Scenario: Существующий acceptance вызов
- **WHEN** существующий клиент запускает обязательный OpenSpec scenario синхронным инструментом
- **THEN** execution сохраняет exact SHA/requirement/scenario/Run trace и привычный результат
- **AND** разрыв клиента не создаёт ложного failure Check Run или rework task
