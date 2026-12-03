## ADDED Requirements

### Requirement: Общий разбор потоков OpenAI-compatible моделей
<!-- id: REQ-ORP-001 -->
Общий propose harness MUST одинаково разбирать SSE в проверке допуска и production worker независимо от границ входных byte chunks. Он MUST сохранять порядок событий и собирать native tool-call fragments по индексу с исходными call IDs, именами и аргументами. Он MUST явно возвращать ошибку при malformed event, top-level `error` внутри SSE при HTTP 200 или незавершённом ответе, а не превращать их в пустой ответ модели.
Источник: message:1
#### Scenario: Provider error внутри HTTP 200
- **WHEN** HTTP status равен 200, а SSE содержит `data: {"error": ...}`
- **THEN** проверка сообщает ошибку потока, а не `no_submit_call` и не успех
#### Scenario: Произвольные границы чанков
- **WHEN** границы байтовых чанков проходят внутри UTF-8 символа, SSE строки или JSON event
- **THEN** парсер восстанавливает одинаковые события и вызовы

### Requirement: Безопасная диагностика каждого раунда
<!-- id: REQ-ORP-002 -->
Проверка propose MUST возвращать администратору ограниченную per-round диагностику: HTTP status, доступный request/generation ID, finish_reason, usage и агрегированную форму событий. Она MUST отделять reasoning от видимого текста. Диагностика MUST NOT содержать API key, полный prompt, reasoning или полные tool arguments и MUST NOT сохраняться в каталоге, постоянных логах или аудите.
Источник: message:1
#### Scenario: Нет видимого content
- **WHEN** endpoint возвращает usage и finish_reason, но content отсутствует
- **THEN** результат показывает форму потока и метаданные, не выдавая отсутствие content за доказанную неспособность
#### Scenario: Чувствительные данные
- **WHEN** ответ содержит ключ, reasoning или полные arguments
- **THEN** выдаваемая и сохраняемая диагностика исключает эти значения

### Requirement: Классификация ошибок поставщика
<!-- id: REQ-ORP-003 -->
Проверка MUST различать HTTP 402 (оплата/лимит), HTTP 429 или эквивалентную временную stream error, постоянный отказ и нарушение протокола. Для 429 она SHOULD ограниченно повторять запрос с учётом Retry-After и общего deadline. Временный отказ MUST NOT считаться неуспешной способностью модели и MUST NOT стирать допуск неизменённой версии deployment.
Источник: message:1
#### Scenario: HTTP 429
- **WHEN** endpoint отвечает HTTP 429 либо сообщает временную ошибку в SSE
- **THEN** результат показывает временную недоступность, число повторов ограничено и `no_submit_call` не создаётся
#### Scenario: HTTP 402
- **WHEN** endpoint отвечает HTTP 402
- **THEN** показывается отдельная причина оплаты/лимита и запрос не повторяется безусловно

### Requirement: Сохранение полного контракта propose
<!-- id: REQ-ORP-004 -->
Проверка допуска и managed worker MUST использовать один нормализованный результат Chat Completions и общий propose harness для многошагового tool calling. Проверка MUST включать в следующий запрос assistant tool_calls и соответствующие tool results с исходными call IDs. Она MUST NOT ослаблять tool_choice, список разрешённых инструментов или семантическую проверку submit_proposal; критерий REQ-MPA-007 остаётся неизменным.
Источник: message:1
#### Scenario: Многошаговый вызов
- **WHEN** первый вызов инструмента получает результат и модель отвечает следующим раундом
- **THEN** проверка отправляет корректную assistant/tool history
#### Scenario: Endpoint несовместим
- **WHEN** модель нарушает обязательный tool calling или историю
- **THEN** результат показывает несовместимость и не принимает искусственный одиночный вызов
