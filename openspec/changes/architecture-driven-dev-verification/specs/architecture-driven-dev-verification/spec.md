## Purpose

Безопасно развёртывать конкретную агентскую реализацию на долговечный Dev-стенд
через внешние инструменты и связывать проверки с фактически развёрнутыми версиями.

## ADDED Requirements

### Requirement: Dev-действие определяется архитектурой и политикой
<!-- id: REQ-ADV-001 -->
Разрешённое Dev-окружение MUST ссылаться на версионируемый deployment binding:
adapter/integration, job, допустимые параметры, secret refs и правила результата.
Произвольный job/URL из текста агента MUST NOT становиться разрешённым действием.
Окружение без binding MUST оставаться читаемым, но не deployable агентом.

#### Scenario: Агент назвал другой Jenkins job
- **WHEN** job отсутствует в применимом binding/profile
- **THEN** trigger отклоняется до внешнего вызова

### Requirement: Deployment input фиксирует все версии и конфигурации
<!-- id: REQ-ADV-002 -->
Каждая deployment session MUST фиксировать commits code/config repositories,
image digests, environment source refs/content digests и adapter parameters.
Изменение постоянной конфигурации агентом MUST проходить через Git-backed traced
workspace/MR. Временные параметры MUST быть ограничены схемой deployment binding
и MUST NOT представляться как сохранённая конфигурация стенда.
Результат MUST показывать фактически развёрнутые версии отдельно от желаемых.

#### Scenario: Конфигурация изменилась перед trigger
- **WHEN** источник больше не совпадает с подготовленным input
- **THEN** запуск требует новой разрешённой версии и не приписывает старый digest новой сессии

### Requirement: Общий Dev защищён на весь цикл проверки
<!-- id: REQ-ADV-003 -->
Платформа MUST координировать один активный verification lease для конфликтующей
области Dev от начала deploy до завершения checks либо явного cleanup. Lease MUST
иметь deadline и fencing. Потеря среды агента MUST NOT сама освобождать стенд.

#### Scenario: Второй change пытается развернуться во время тестов
- **WHEN** первый держит lease на ту же область
- **THEN** второй ожидает с видимой причиной и не вызывает внешний deploy

### Requirement: Внешний деплой восстанавливается без слепого повтора
<!-- id: REQ-ADV-004 -->
Внешний инструмент MUST подключаться реализацией версионируемого общего
DeploymentAdapter, а не менять общий lifecycle Jenkins-specific сущностями.
Trigger MUST использовать continuity-журнал и устойчивый idempotency/correlation
key. После потерянного ответа система MUST сверять Jenkins по external ID/key.
Неопределённость MUST блокировать продолжение, если adapter не обеспечивает
безопасный повтор или поиск. Callback MUST проверять происхождение и связь.

#### Scenario: Агент уничтожен после отправки trigger
- **WHEN** новый исполнитель продолжает deployment session
- **THEN** он находит прежний job или показывает unknown, не создавая второй вслепую

#### Scenario: Adapter не поддерживает отмену
- **WHEN** вызывающий запрашивает cancel, а negotiated capabilities его не содержат
- **THEN** платформа не выдумывает успешную отмену и показывает неподдерживаемое действие

### Requirement: Ожидание Jenkins не удерживает агента
<!-- id: REQ-ADV-005 -->
После регистрации внешней операции система MUST уметь освободить временную среду
агента. Подтверждённое событие или ограниченная status-сверка MUST возобновить
работу новой попыткой. Timeout, failure и cancellation MUST различаться.

#### Scenario: Jenkins завершился без живого agent Pod
- **WHEN** подписанный результат получен после освобождения среды
- **THEN** состояние сохранено и разрешённая новая попытка продолжает проверки

### Requirement: Проверки относятся к фактически развёрнутой версии
<!-- id: REQ-ADV-006 -->
До принятия Dev-check система MUST сверить deployed versions и config digests с
deployment input. Несовпадение MUST пометить сессию superseded/contaminated и
MUST NOT подтверждать исходный MR. Check Run MUST ссылаться на deployment session.

#### Scenario: Стенд изменён вне сессии
- **WHEN** фактическая версия отличается во время теста
- **THEN** успешный тест не считается evidence для исходной версии

### Requirement: Логи и метрики читаются в ограниченном контексте
<!-- id: REQ-ADV-007 -->
Агент MUST получать observability data только через разрешённый adapter/MCP с
environment/service/time/correlation scope, лимитами и redaction. Сырые ссылки
и запрос MUST сохраняться; вывод агента MUST быть помечен как inference и MUST
NOT заменять terminal status внешней системы.

#### Scenario: Запрос захватывает другой стенд или секрет
- **WHEN** данные выходят за разрешённый scope либо содержат secret pattern
- **THEN** чужие данные не выдаются, секрет редактируется и факт фиксируется

### Requirement: Dev-сессия и блокеры видны одинаково человеку и агенту
<!-- id: REQ-ADV-008 -->
UI, REST и MCP MUST показывать holder/queue, desired и actual versions, внешний
job, waiting/failure/unknown/contaminated, проверки и evidence. Причина ожидания
Dev MUST отличаться от task dependency и human gate. Освобождение MUST сохранять
историю и ссылки на результаты.

#### Scenario: Задача ожидает общий Dev
- **WHEN** пользователь или агент открывает её состояние
- **THEN** видны удерживающий change/run и deadline без раскрытия недоступных данных
