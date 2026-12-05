# repository-mirrors Specification

## Purpose

Управляемо синхронизировать репозитории платформы с внешними Git remote, включая приватные HTTPS и SSH, с безопасной семантикой обновления refs и диагностируемыми попытками.

## Requirements

### Requirement: Credentials зеркала управляются в области организации
<!-- id: REQ-RMR-001 -->
Источник: message:2
Платформа MUST позволять администратору организации создавать и выбирать credentials для зеркал с непрозрачным идентификатором секрета. MUST поддерживаться HTTPS token, HTTPS username/password и SSH private key. Секрет MUST NOT возвращаться при чтении списка и MUST NOT удаляться каскадно вместе с зеркалом. Если секрет отсутствует, удалён или несовместим с типом remote, попытка MUST завершаться явной диагностикой, а не anonymous fallback.

#### Scenario: Администратор создаёт HTTPS credential
- **WHEN** администратор организации сохраняет HTTPS token или username/password
- **THEN** API возвращает opaque secret id и не возвращает значение секрета при последующем чтении

#### Scenario: Приватный remote без credential
- **WHEN** зеркало обращается к приватному remote без credential
- **THEN** попытка завершается явной ошибкой о требуемых credentials и это состояние попадает в историю

#### Scenario: Секрет удалён после настройки зеркала
- **WHEN** credential, на который ссылается зеркало, удалён или отключён
- **THEN** зеркало остаётся видимым, а следующая попытка содержит диагностируемую ошибку о недоступном credential

### Requirement: Git transport не раскрывает credentials и проверяет SSH host key
<!-- id: REQ-RMR-002 -->
Источник: message:2
Git transport MUST передавать HTTPS secrets через askpass/credential helper, а SSH private key — через временный файл с правами 0600. Секреты MUST NOT попадать в argv, URL, tracing, логи или текст ошибок. SSH MUST использовать управляемый ключ и `known_hosts`; host key verification MUST NOT отключаться, а ambient ключ хоста MUST NOT использоваться. Временные credential-файлы MUST удаляться после завершения или отмены операции.

#### Scenario: HTTPS token используется без утечки
- **WHEN** Git выполняет fetch или push к приватному HTTPS remote
- **THEN** remote получает credential, а наблюдение argv и логов не обнаруживает token или пароль

#### Scenario: SSH deploy key и host verification
- **WHEN** Git выполняет операцию к `ssh://` или `git@host:path` remote с deploy key
- **THEN** используется временный ключ и known_hosts, а неизвестный host key приводит к отказу

### Requirement: Направления pull, push и both сохраняют безопасные refs
<!-- id: REQ-RMR-003 -->
Источник: message:2
Платформа MUST поддерживать `pull`, `push` и `both`. Для `both` входящие refs MUST сначала загружаться в отдельное пространство зеркала и MUST обновлять локальные ветки только при создании отсутствующей ветки или fast-forward. Divergence MUST быть отражён как конфликт без перезаписи локальной ветки. Push MUST быть non-force по умолчанию; отклонённые refs MUST быть доступны в статусе и истории. Любой разрешённый force режим MUST быть явным и аудируемым.

#### Scenario: Both принимает fast-forward
- **WHEN** remote branch является fast-forward относительно локальной ветки
- **THEN** локальная ветка обновляется, а попытка перечисляет обновлённый ref

#### Scenario: Both обнаруживает divergence
- **WHEN** remote и локальная ветки содержат независимые коммиты
- **THEN** локальная ветка остаётся без изменений, а попытка сообщает конфликт и remote ref

#### Scenario: Push отклонён remote
- **WHEN** remote отклоняет обновление ветки как non-fast-forward
- **THEN** локальный ref не force-push'ится, а отклонённая ветка отображается в статусе и истории

### Requirement: Зеркальная синхронизация защищена от echo loop
<!-- id: REQ-RMR-004 -->
Источник: message:2
Изменения refs, опубликованные pull-попыткой, MUST не инициировать обратный push тем же зеркалом. Событие обновления MUST переносить корреляцию с mirror и sync attempt, а push consumer MUST пропускать собственные коррелированные события.

#### Scenario: Pull не запускает обратный push
- **WHEN** pull обновляет refs репозитория, связанного с тем же remote зеркалом
- **THEN** push consumer распознаёт provenance попытки и не отправляет эти refs обратно

#### Scenario: Пользовательский push не подавляется
- **WHEN** refs меняются обычным пользовательским push без mirror provenance
- **THEN** push mirror продолжает отправлять изменения на remote

### Requirement: Попытки синхронизации доступны через API
<!-- id: REQ-RMR-005 -->
Источник: message:2
Платформа MUST сохранять историю попыток с направлением, временем начала и окончания, статусом, обновлёнными refs, отклонёнными refs, санитизированной ошибкой и длительностью. Записи MUST иметь ограниченный retention. `GET /repos/{id}/mirrors/{mirror_id}/syncs` MUST возвращать историю только для указанного зеркала и репозитория.

#### Scenario: Успешная попытка доступна в истории
- **WHEN** попытка синхронизации обновляет refs
- **THEN** API истории возвращает направление, время, статус, refs и длительность

#### Scenario: Ошибка доступна без секрета
- **WHEN** Git transport завершает попытку ошибкой аутентификации
- **THEN** API показывает безопасную причину отказа и ни одна часть секрета или URL userinfo не присутствует в ней

### Requirement: UI настраивает зеркало и показывает историю
<!-- id: REQ-RMR-006 -->
Источник: message:2
Страница зеркал MUST позволять выбрать направление, выбрать или создать credential, показать тип credential без значения секрета, отображать направление каждой записи и открывать её историю с диагностикой попыток.

#### Scenario: Создание приватного зеркала из UI
- **WHEN** администратор репозитория выбирает remote, направление и HTTPS/SSH credential
- **THEN** UI создаёт зеркало и показывает его направление и ссылку на историю

#### Scenario: Просмотр истории зеркала
- **WHEN** администратор открывает историю зеркала
- **THEN** UI показывает время, направление, статус, refs, длительность и безопасное сообщение ошибки

### Requirement: Импорт выполняет первый pull синхронно
<!-- id: REQ-RMR-007 -->
Источник: message:2
Импорт репозитория MUST сохранять синхронный первый pull до успешного завершения операции импорта и MUST использовать те же credential и безопасный transport правила, что и плановые попытки.

#### Scenario: Импорт приватного remote
- **WHEN** администратор импортирует репозиторий из приватного HTTPS или SSH remote с credential
- **THEN** импорт завершается после первого успешного fetch и возвращает репозиторий с импортированными refs
### Requirement: Работа зеркал идёт через долговечную очередь с ограниченной конкурентностью
<!-- id: REQ-RMR-008 -->
Платформа MUST хранить работу синхронизации зеркала как долговечную запись с временем запуска, lease, числом попыток и последней ошибкой, и MUST забирать её пачками с блокировкой строки, а не последовательным обходом всех зеркал. Число одновременных fetch/push MUST быть ограничено на ноде и на внешний хост/креденшл. Каждый внешний вызов MUST иметь таймаут, а зависшее зеркало MUST NOT задерживать остальные. Время запуска MUST рассеиваться, чтобы тысячи зеркал не стартовали одновременно. Backlog и лаг MUST быть наблюдаемыми.

#### Scenario: Тысячи зеркал и одно зависшее
- **WHEN** в очереди тысячи зеркал, а один внешний хост не отвечает
- **THEN** остальные зеркала продолжают синхронизироваться ограниченным числом воркеров
- **AND** зависшая работа освобождает слот по таймауту и уходит в backoff

#### Scenario: Две ноды и одна работа
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-sync-work-queue; command=Конкурентный PostgreSQL claim, отсутствие двойной выдачи и durable-повтор после backoff -->
- **WHEN** две ноды забирают работу одновременно
- **THEN** каждое зеркало выполняет одна нода, и работа не дублируется

#### Scenario: Общие host и credential лимиты между нодами
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-sync-slot-leases; command=Общий PostgreSQL лимит не превышается при одновременной работе двух limiter-инстансов -->
- **WHEN** две ноды одновременно запускают синхронизацию зеркал к одному внешнему host или с одним credential
- **THEN** суммарное число активных операций не превышает настроенный предел соответствующего scope

### Requirement: Статус синхронизации правдив по каждому направлению
<!-- id: REQ-RMR-009 -->
Платформа MUST хранить и показывать статус pull и push раздельно. Успешный pull MUST NOT перетирать ошибку push. Попытка MUST называть фактически выполненное направление. Пустой перенос MUST отображаться как «нечего переносить», а не как успешная синхронизация.

#### Scenario: Push падает, pull успешен
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-direction-status; command=cargo test --locked -p server mirror_sync_tests::both_pull_records_safe_history_and_correlated_events_skip_the_real_push_consumer -->
- **WHEN** у `both`-зеркала pull каждые пять минут успешен, а push отклонён
- **THEN** API и UI показывают ошибку push, а не общий success
- **AND** отклонённые refs видны в истории

#### Scenario: Переносить нечего
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-direction-status; command=cargo test --locked -p server mirror_sync_tests::an_unchanged_pull_is_reported_as_nothing_to_transfer -->
- **WHEN** у репозитория нет refs для передачи
- **THEN** статус говорит «нечего переносить», а не «синхронизировано»

### Requirement: Начальный push и durable-ретрай
<!-- id: REQ-RMR-010 -->
Создание push или both зеркала MUST ставить в очередь начальную передачу существующих refs, не дожидаясь нового события репозитория. Неудачная передача MUST оставаться в очереди и повторяться с backoff; потеря из-за временной недоступности внешней системы MUST NOT считаться окончательной. События одного репозитория MAY коалесцироваться в одну работу.

#### Scenario: Зеркало создано на репозиторий с историей
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-push-queue; command=cargo test --locked -p server mirror_sync_tests::a_new_push_mirror_sends_existing_history_without_a_new_commit -->
- **WHEN** администратор создаёт push-зеркало на непустой репозиторий
- **THEN** внешний remote получает существующие ветки без нового коммита в платформе

#### Scenario: Внешний хост недоступен
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-push-queue; command=cargo test --locked -p server mirror_sync_tests::an_unavailable_push_host_is_retried_later_instead_of_lost -->
- **WHEN** push не удался из-за временной ошибки
- **THEN** работа остаётся в очереди и повторяется позже
- **AND** её состояние видно в истории

### Requirement: Ручная синхронизация направления
<!-- id: REQ-RMR-011 -->
Администратор MUST иметь возможность поставить в очередь синхронизацию выбранного направления идемпотентно: повторный запрос до выполнения MUST возвращать ту же работу, а не запускать второй процесс мимо очереди.

#### Scenario: Повторный клик
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-manual-sync; command=cargo test --locked -p server mirror_sync_tests::a_manual_sync_is_idempotent_and_lands_in_history_once -->
- **WHEN** администратор дважды запрашивает синхронизацию одного направления
- **THEN** в очереди остаётся одна работа, и в истории видна одна попытка

### Requirement: Credentials зеркал управляются из интерфейса без раскрытия секрета
<!-- id: REQ-RMR-012 -->
Список credentials MUST показывать метаданные (label, kind, active, даты создания и изменения) и MUST NOT возвращать значение секрета ни в API, ни в UI. Редактирование MUST заменять label/kind и ротировать секрет, удаляя прежний после успешного сохранения. Удаление MUST отзывать credential: секрет удаляется, запись остаётся неактивной историей. Отозванный credential MUST NOT предлагаться при создании зеркала, а зеркало, ссылающееся на недоступный credential, MUST показывать явную ошибку.

#### Scenario: Просмотр и редактирование
- **WHEN** администратор открывает список credentials и меняет пароль существующего
- **THEN** он видит label/kind/active без секрета
- **AND** после сохранения зеркала используют новый секрет, а старый удалён

#### Scenario: Отзыв
- **WHEN** администратор удаляет credential
- **THEN** credential становится неактивным и исчезает из выбора при создании зеркала
- **AND** зеркало с этим credential сообщает явную ошибку, а не успех

### Requirement: Список репозиториев показывает подключённое зеркало
<!-- id: REQ-RMR-013 -->
Список репозиториев MUST показывать, подключено ли к репозиторию зеркало, его направление(я), статус по каждому направлению и время последней попытки, получая сводку вместе со списком, а не отдельным запросом на строку. Сводка MUST NOT содержать remote URL и значения секретов; расширенные данные зеркала остаются администратору. Отсутствие зеркала и «никогда не синхронизировалось» MUST отличаться от успешной синхронизации. Детали MUST открываться из списка без перехода в админский раздел.

#### Scenario: Репозиторий с зеркалом в списке
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-list-summary; command=cargo test --locked -p server mirror_sync_tests::the_repository_list_carries_the_mirror_summary_in_bulk -->
- **WHEN** читатель открывает список репозиториев организации
- **THEN** у репозитория с зеркалом видно направление и статус последней синхронизации
- **AND** можно раскрыть сводку и перейти к истории

#### Scenario: Репозиторий без зеркала
<!-- acceptance: required -->
<!-- verify: context=ci/mirror-list-summary; command=cargo test --locked -p server mirror_sync_tests::the_repository_list_carries_the_mirror_summary_in_bulk -->
- **WHEN** у репозитория нет зеркала
- **THEN** список не показывает бейдж зеркала и не делает отдельный запрос за ним
