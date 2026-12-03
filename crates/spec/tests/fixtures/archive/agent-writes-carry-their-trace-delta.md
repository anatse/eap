## MODIFIED Requirements

### Requirement: An Agent Run has bounded and revocable authority
<!-- id: REQ-AGENT-SDD-010 -->
The platform MUST derive a short-lived run grant from the approved change and
task scope, including allowed repositories, paths, MCP tools, and expiration. An
Agent Run MAY be opened by an agent actor as well as by a human; where risk
policy requires human approval, the run MUST NOT begin work until that approval
is recorded.

#### Scenario: A run receives only task-scoped authority
- **WHEN** an authorized actor opens a run for one repository task
- **THEN** its grant contains no repository, path, or tool outside the task and
  applicable risk policy
- **AND** every use of that grant is attributed to the run

#### Scenario: An agent opens its own run
- **WHEN** an agent actor opens a run against a task adopted in a repository it may write
- **THEN** the run is created without a human creating it first
- **AND** its grant is still bounded to that task's scope

#### Scenario: Risk approval gates the start of work
- **WHEN** a run's risk policy requires human approval and none is recorded yet
- **THEN** the run cannot yet authorize a repository write
- **AND** the pending approval is visible on the run timeline

#### Scenario: Out-of-scope access is denied without disclosure
- **WHEN** the run attempts a forbidden repository, path, or MCP operation
- **THEN** the operation is denied before protected content is returned
- **AND** the denial and policy reason are attached to the run timeline

#### Scenario: Terminal runs lose authority
- **WHEN** a run completes, fails, is cancelled, times out, or is revoked
- **THEN** its grant can no longer authenticate a new operation
- **AND** grant revocation is recorded as a server-confirmed fact

## ADDED Requirements

### Requirement: Агентская запись в репозиторий выполняется под Agent Run, привязанным к принятой задаче
<!-- id: REQ-AGENT-SDD-035 -->
Когда запись в репозиторий — предложение изменения файла, коммит рабочего
пространства, открытие merge request — выполняется токеном агента
(`TokenKind::Agent`), платформа MUST требовать, чтобы вызов был отнесён к
действующему нетерминальному Agent Run, чья задача адоптирована в этом
репозитории, и MUST отклонять такой вызов без следа. Требование действует как
настройка уровня репозитория: значение по умолчанию — требовать; репозиторий
MAY явно отключить его, и более частный уровень переопределяет более общий (тот
же порядок разрешения, что у REQ-AGENT-SDD-033/034). Когда не объявлено ни на
одном уровне, требование действует. Та же запись человеческим токеном MUST NOT
быть затронута ни при каком значении настройки.

#### Scenario: Агентская запись без Agent Run отклоняется
- **WHEN** токен агента предлагает изменение файла или открывает merge request, не называя Agent Run, в репозитории, где настройка не отключена
- **THEN** платформа отклоняет вызов
- **AND** сообщение называет отсутствующий след, а не общую ошибку

#### Scenario: Запись под завершённым run отклоняется
- **WHEN** токен агента пишет, называя Agent Run в терминальном состоянии
- **THEN** платформа отклоняет вызов
- **AND** называет причиной терминальное состояние run

#### Scenario: Запись под run, чья задача не адоптирована здесь, отклоняется
- **WHEN** токен агента пишет под Agent Run, задача которого не адоптирована в этом репозитории
- **THEN** платформа отклоняет вызов
- **AND** не создаёт ни коммита, ни ветки, ни merge request

#### Scenario: Репозиторий без объявленной настройки под запретом
- **WHEN** ни репозиторий, ни его организация не объявляли эту настройку
- **THEN** агентская запись без следа отклоняется
- **AND** значение по умолчанию — требовать, а не разрешать

#### Scenario: Репозиторий явно отключил требование
- **WHEN** репозиторий объявил настройку отключённой и токен агента пишет без Agent Run
- **THEN** запись проходит
- **AND** это отключение видно тому, кто читает настройку репозитория

#### Scenario: Человеческий токен пишет без Agent Run
- **WHEN** человеческий токен делает ту же самую запись без Agent Run
- **THEN** запись проходит
- **AND** правило про агентский след её не касается

### Requirement: Ad-hoc агентская работа привязывается к постоянному «operations», а не требует отдельного change
<!-- id: REQ-AGENT-SDD-036 -->
Платформа MUST NOT требовать отдельного OpenSpec change для агентской работы,
которая не меняет контракт поведения — правок инфраструктуры, тестов, оснастки,
рефакторинга. Платформа MUST предоставлять на репозиторий постоянную сущность
изменения вида «operations», не порождённую спецификацией и освобождённую от
правила архивации, к которой такая работа привязывается. Эта сущность MUST
заводиться явным обращением — предпочтительно агентом, — а не появляться
автоматически. Каждый пункт ad-hoc работы MUST быть отдельной задачей под
«operations», чтобы запуски различались в таймлайне. След
(`agent_run_id` + `repository_change_id` + `agent_task_id`) остаётся непустым и
для ad-hoc работы.

#### Scenario: Инфраструктурная правка привязана к следу без нового change
- **WHEN** агент заводит «operations», создаёт под ним задачу на этот пункт, открывает Agent Run и merge request
- **THEN** merge request несёт полный след через задачу «operations»
- **AND** для этого не заведён новый каталог `openspec/changes/`

#### Scenario: «operations» заводится явным действием, а не само
- **WHEN** агент впервые делает ad-hoc правку в репозитории без «operations»
- **THEN** он заводит «operations» отдельным обращением
- **AND** платформа не создаёт его молча на первой записи

#### Scenario: Каждый пункт работы — своя задача
- **WHEN** агент делает две несвязанные ad-hoc правки
- **THEN** каждая идёт под своей задачей и своим Agent Run
- **AND** таймлайн различает их, а не сливает в одну

#### Scenario: «operations» не выглядит как обычный change
- **WHEN** кто-либо перечисляет изменения спецификации репозитория
- **THEN** «operations» не появляется среди них как обычный change
- **AND** не сообщается завершённым или подлежащим архивации

### Requirement: Порядок работы, доводящий агента до следа, доставляется на старте
<!-- id: REQ-AGENT-SDD-037 -->
Рабочее соглашение, отдаваемое платформой (REQ-AGENT-SDD-028), и указатель на
него в `InitializeResult.instructions` (REQ-AGENT-SDD-029) MUST описывать полную
петлю, которую агент проходит, чтобы внести изменение: адоптировать change (или
взять постоянную задачу), открыть Agent Run под задачу, claim'ить задачу,
открыть merge request, несущий след run и задачи, завершить задачу. Агент,
подключившийся впервые и не знающий о проекте, MUST быть способен произвести
merge request со следом из одного лишь интерфейса инструментов, без человека,
который его перенаправляет.

#### Scenario: Порядок называет всю петлю
- **WHEN** агент получает рабочее соглашение своего контекста
- **THEN** порядок работы называет adopt, Agent Run, claim, merge request со следом и завершение задачи в их последовательности

#### Scenario: Агент доходит до следа без подсказки человека
- **WHEN** агент, ничего не знающий о проекте, следует полученному порядку
- **THEN** он открывает merge request, несущий след run и задачи
- **AND** этот merge request виден в трассировке изменения

#### Scenario: Указание на отклонение видно до первого действия
- **WHEN** агент получает `instructions` на `initialize`
- **THEN** среди них сказано, что агентская запись без Agent Run и адоптированной задачи отклоняется
- **AND** это сказано до выполнения любого действия

### Requirement: Отклонение агентской записи без следа объяснимо и восстановимо
<!-- id: REQ-AGENT-SDD-038 -->
Когда платформа отклоняет агентскую запись за отсутствие следа, ответ MUST
содержать достаточно, чтобы агент сам дошёл до допустимого состояния: какой
элемент следа отсутствует и каким обращением он заводится. Платформа MUST NOT
отклонять молча и MUST NOT требовать, чтобы правильную последовательность агенту
сообщил человек.

#### Scenario: Отказ называет следующее обращение
- **WHEN** агентская запись отклонена за отсутствие Agent Run
- **THEN** ответ называет обращение, которым Agent Run открывается
- **AND** агент может продолжить, не спрашивая человека

#### Scenario: Отказ за неадоптированную задачу отличается от отказа за отсутствие run
- **WHEN** Agent Run назван, но его задача не адоптирована в этом репозитории
- **THEN** ответ называет именно это, а не отсутствие run
