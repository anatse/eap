## Purpose

Автономно запускать разрешённые агентские задачи в опциональном управляемом пуле,
изолированном от основного API и совместимом с внешними workers.

## ADDED Requirements

### Requirement: Управляемое исполнение является отдельным опциональным сервисом
<!-- id: REQ-MAE-001 -->
Платформа MUST поддерживать отдельный отключаемый controller управляемых агентов.
Отключение или отказ controller MUST NOT останавливать Git/API и MUST NOT запрещать
внешним workers использовать общий task/run контракт. Основной server MUST NOT
исполнять модельный цикл внутри request/background runtime.

#### Scenario: Controller не развёрнут
- **WHEN** репозиторий использует external mode
- **THEN** внешний worker продолжает claim и run без managed service

### Requirement: Режим диспетчеризации задаётся для области
<!-- id: REQ-MAE-002 -->
Уполномоченный администратор MUST выбирать external, managed или mixed для System/
репозитория. Более узкая настройка MUST иметь определённый приоритет. В mixed
только один исполнитель MUST получить владение задачей через общий атомарный claim.

#### Scenario: Внешний и управляемый worker получили одно событие
- **WHEN** оба одновременно захватывают задачу в mixed mode
- **THEN** один получает владение, второй — конфликт без второго run исполнения

### Requirement: Controller выбирает только разрешённый готовый профиль
<!-- id: REQ-MAE-003 -->
До запуска controller MUST применить agent-profiles-and-access: область, readiness,
capabilities, бюджет, policy, isolation и concurrency. Отсутствие профиля MUST
оставлять объяснимое ожидание и MUST NOT приводить к запуску произвольной модели.

#### Scenario: Профиль не удовлетворяет изоляции
- **WHEN** задача требует более сильный класс, чем готов предоставить worker
- **THEN** Job не создаётся, причина сохраняется

### Requirement: Каждая попытка исполняется в ограниченной временной среде
<!-- id: REQ-MAE-004 -->
Попытка MUST работать в отдельном Kubernetes Job с закреплённым image digest,
requests/limits, deadline, service account, сетью и фактическим isolation runtime.
Минимальный требуемый класс MUST NOT понижаться молча. Docker socket и общий
записываемый checkout MUST NOT передаваться среде.

#### Scenario: Kata недоступна для требующего её профиля
- **WHEN** кластер не подтверждает нужный runtimeClass
- **THEN** попытка не стартует как обычный container и показывает блокер

### Requirement: Диспетчеризация и создание среды идемпотентны
<!-- id: REQ-MAE-005 -->
Повтор события, restart controller или две его реплики MUST NOT создавать две
активные среды одной попытки. Намерение создать Job MUST сохраняться до вызова,
а восстановление MUST сверять платформу и Kubernetes по устойчивому ключу.

#### Scenario: Controller упал после создания Job до записи ответа
- **WHEN** другая реплика продолжает reconciliation
- **THEN** она находит существующий Job либо фиксирует неопределённость, не создавая новый вслепую

### Requirement: Ожидание освобождает вычислительную среду
<!-- id: REQ-MAE-006 -->
Когда работа ждёт зависимость, человека или внешнюю операцию, controller MUST
сохранить checkpoint и завершить Job. Событие или ограниченная сверка MUST создать
новую попытку по continuity-контракту. Ожидание MUST NOT удерживать модельный
процесс или CPU loop.

#### Scenario: Агент ждёт Jenkins
- **WHEN** внешний job зарегистрирован и агенту нечего исполнять
- **THEN** Kubernetes Job агента завершается, а ожидание остаётся видимым и восстанавливаемым

### Requirement: Потерянная среда восстанавливается как новая попытка
<!-- id: REQ-MAE-007 -->
Исчезновение Job без terminal report MUST фиксироваться как lost. В пределах
retry, budget и policy controller MUST запустить новый Agent Run/attempt из
последнего подтверждённого checkpoint с новым grant; старое владение MUST быть fenced.

#### Scenario: Pod уничтожен во время изменения кода
- **WHEN** сохранён checkpoint и Pod исчез
- **THEN** новая попытка продолжает без старого диалога и старая не может записывать

### Requirement: Harness подключается через версионируемый контракт событий
<!-- id: REQ-MAE-008 -->
Adapter MUST сообщать readiness, lifecycle, tool/model events, usage, checkpoint,
cancel и outcome в нормализованной версии схемы. Политика и task state MUST
оставаться источниками платформы. Отсутствующее usage MUST быть unknown.

#### Scenario: Adapter заменён другой библиотекой
- **WHEN** новый adapter проходит один contract suite
- **THEN** controller сохраняет тот же task/run/checkpoint lifecycle без миграции внутренней сессии

### Requirement: Фоновая работа ограничена и наблюдаема в покое
<!-- id: REQ-MAE-009 -->
Controller MUST иметь bounded concurrency, rate limits, backoff/jitter, deadlines
и постраничную reconciliation. Метрики MUST различать idle, waiting, throttled,
running и unhealthy. Объём файлов репозиториев MUST NOT определять частоту полного
переобхода при отсутствии событий.

#### Scenario: Много репозиториев без доступных задач
- **WHEN** система находится в покое
- **THEN** controller не сканирует циклически все файлы и не создаёт новые runs
- **AND** метрики объясняют оставшуюся фоновую активность
