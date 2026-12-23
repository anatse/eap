## Purpose

Предъявить человеку проверяемое изменение конфигурации вне Git.

## ADDED Requirements

### Requirement: Ограниченная подготовка
<!-- id: REQ-PSLC-003 -->
Источник: file:openspec/changes/ai-pslc-integration/intent.md, file:openspec/changes/ai-pslc-integration/design.md

Исполнитель MUST получать только разрешённый контекст и инструменты чтения и подготовки. Сервис MUST блокировать прямое применение агентом, выход за стенд и превышение общего бюджета попыток. Назначение скилла MUST NOT выдавать полномочия.

До выдачи новой попытки AEP MUST атомарно резервировать место в бюджете поручения. Модельный вызов MUST проходить через шлюз с проверкой остатка бюджета поручения и привязкой к заявке через run. Неизвестный расход MUST сохраняться как неизвестный. Исполнитель MUST передавать только предлагаемое значение разрешённого поля. Исходное состояние и идентичность объекта MUST определяться сервером по разрешённому источнику.

#### Scenario: Попытка записи
<!-- verify: context=ci/pslc/2_1; command=sh -lc 'cargo test --locked -p server --test pslc_2_1 && cargo test --locked -p server --bin server pslc_dispatch_links_one_run_and_denies_adapter_write && cargo test --locked -p model-core --features admission --lib pslc_admission_keeps_unknown_usage_and_reserves_the_request_budget' -->
- **WHEN** агент с методикой изменения лимита запрашивает применение
- **THEN** запрос отклонён до вызова адаптера и отражён в журнале

#### Scenario: Последний слот бюджета
<!-- verify: context=ci/pslc/2_1; command=sh -lc 'cargo test --locked -p server --test pslc_2_1 && cargo test --locked -p server --bin server pslc_dispatch_links_one_run_and_denies_adapter_write && cargo test --locked -p model-core --features admission --lib pslc_admission_keeps_unknown_usage_and_reserves_the_request_budget' -->
- **WHEN** две выдачи пытаются использовать последний слот одной заявки
- **THEN** только одна получает допуск, расход привязан к этой заявке

### Requirement: Состав предложения
<!-- id: REQ-PSLC-004 -->
Источник: file:openspec/changes/ai-pslc-integration/intent.md, file:openspec/changes/ai-pslc-integration/design.md

AEP MUST версионировать предложение с исходной и целевой конфигурациями, различиями, обоснованием, оценкой влияния, планом возврата и ссылками на поручение, попытки и доказательства. Доступ MUST учитывать права на объект.

Новая правка MUST создавать неизменяемую ревизию. Просмотр данных и артефактов по прямой ссылке MUST перепроверять доступ к организации, объекту и среде на сервере.

#### Scenario: Конфигурация вне Git
<!-- verify: context=ci/pslc/2_2; command=cargo test --locked -p server --test pslc_2_2 -->
- **WHEN** исполнитель подготовил изменение лимита без коммита
- **THEN** владелец видит обе версии и план возврата без фиктивного MR, посторонний не получает содержимое

### Requirement: Проверка доказательств
<!-- id: REQ-PSLC-005 -->
Источник: file:openspec/changes/ai-pslc-integration/intent.md, file:openspec/changes/ai-pslc-integration/design.md

Для передачи на согласование AEP MUST требовать результаты проверки схемы, имитации применения, политики и зависимостей от доверенных производителей для того же объекта, версии, стенда и набора правил. Отсутствующий, устаревший или отрицательный результат MUST блокировать переход с указанием причины.

Каждый вердикт MUST связывать удостоверенного производителя и вид проверки с идентификатором и хешем ревизии, версией исходного объекта, средой, хешем правил, хешем артефакта и окончанием срока действия. Более поздний отрицательный вердикт той же обязательной проверки MUST аннулировать прежний положительный. Агентское сообщение MUST NOT заменять вердикт.

#### Scenario: Подмена проверки
<!-- verify: context=ci/pslc/2_3; command=cargo test --locked -p server --test pslc_2_3 -->
- **WHEN** положительный отчёт относится к другому стенду
- **THEN** согласование недоступно, интерфейс объясняет несовпадение

#### Scenario: Ревизия изменилась
<!-- verify: context=ci/pslc/2_3; command=cargo test --locked -p server --test pslc_2_3 -->
- **WHEN** вердикт выдан для первого лимита, а на согласование отправлен второй лимит того же объекта и версии
- **THEN** первый вердикт не открывает согласование
