## Purpose

Связать существующие Proposal, Specification, Acceptance, Adoption, Execution,
Verification и MR в один lifecycle, в котором дефект реализации исправляется без
изменения нормативного требования, adopted-задачи не запускаются до
утверждённой конфигурации и release, а eligibility объясняется единообразно.
Контракт переиспользует S3 execution integrity, adoption, autonomy и
observability; он не вводит второй task lifecycle или execution resolver.

## ADDED Requirements

### Requirement: Change имеет независимую классификацию
<!-- id: REQ-SDEL-001 -->

`spec_change` MUST хранить `change_class` со значениями `functional`,
`implementation_correction`, `technical_improvement`, `operational`. Эта
характеристика MUST быть отдельной от `repository_change.kind` и MUST NOT
заменять её. Functional change MUST требовать нормативную delta.
Technical improvement и operational change MUST требовать delta, если меняют
нормативные требования или архитектурные контракты. Классификация MUST NOT
позволять обойти обязательную спецификацию новой функциональности.

#### Scenario: Функциональное изменение без delta
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-functional-without-delta; command=cargo test --locked -p spec --lib proposal_check::tests::a_functional_change_without_a_delta_is_refused -->
- **WHEN** изменение классифицировано как `functional` и не содержит нормативной delta
- **THEN** proposal отклоняется

#### Scenario: Классификация не подменяет repository change
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-classification-bypass; command=cargo test --locked -p spec --lib proposal_check::tests::a_nonfunctional_class_cannot_add_requirements -->
- **WHEN** change имеет `change_class=implementation_correction` и связанный `repository_change.kind=operations`
- **THEN** обе характеристики сохраняются независимо

### Requirement: Implementation correction не требует изменения требования
<!-- id: REQ-SDEL-002 -->

Implementation correction MAY не содержать нормативную delta, если она прямо
ссылается на существующие stable Requirement IDs и подтверждает расхождение
observed и expected behavior. Такая correction MUST содержать observed
behavior, expected behavior, reproduction evidence, scope и verification
criteria. `design.md` MUST NOT требоваться, если архитектурное решение
отсутствует. Нормативный текст требования MUST NOT переписываться, а фиктивная
`MODIFIED` delta, повторяющая неизменённый текст, MUST быть отклонена.
Успешная proposal validation MUST NOT означать автоматическое Owner Acceptance:
принятие остаётся существующим human review/merge gate.

#### Scenario: Исправление без delta
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-correction-without-delta; command=cargo test --locked -p spec --lib proposal_check::tests::an_implementation_correction_with_refs_is_accepted_without_a_normative_delta -->
- **WHEN** implementation correction ссылается на REQ-AUTH-001 и содержит observed/expected/reproduction/scope/verification
- **THEN** proposal принимается без нормативной delta

#### Scenario: Фиктивная delta
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-fictional-modified-delta; command=cargo test --locked -p spec --lib proposal_check::tests::a_modified_delta_that_repeats_the_accepted_requirement_is_refused -->
- **WHEN** correction добавляет `MODIFIED` delta, текст которой совпадает с действующим требованием
- **THEN** proposal отклоняется

### Requirement: Источник истины и trace сохраняются
<!-- id: REQ-SDEL-003 -->

Correction metadata MUST храниться прежде всего в версионируемых OpenSpec
artifacts (`proposal.md`, `design.md`, `tasks.md`, `evidence/`). PostgreSQL
MUST хранить структурированную проекцию принятого источника, а не
альтернативную редактируемую спецификацию. Платформа MUST сохранять source SHA,
stable requirement identity, SDC binding и repository scope. Прямые requirement
references MUST сохраняться при adoption и archive. Последующее изменение или
удаление требования MUST NOT терять исторические ссылки.

#### Scenario: Trace после archive
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-correction-trace; command=cargo test --locked -p server tests::spec_trace_tests::the_trace_of_a_task_reads_runs_merge_requests_and_the_verdict_from_platform_records -->
- **WHEN** implementation correction принята и заархивирована
- **THEN** requirement reference, source SHA и evidence доступны в trace
- **AND** нормативный текст требования не изменён

### Requirement: Adoption атомарно фиксирует intent и hold
<!-- id: REQ-SDEL-004 -->

Adoption MUST атомарно фиксировать execution intent и durable hold/release
вместе с материализацией adopted tasks либо MUST использовать доказанно
race-free контракт. Controller MUST NOT видеть частично подготовленную
dispatch-eligible задачу. Adoption MUST поддерживать hold всего change и
отдельных задач. Повторная adoption MUST NOT создавать дубликаты и MUST NOT
снимать ранее установленный hold.

Effective release MUST вычисляться из двух durable состояний: change hold и
task-specific hold. Change hold MUST иметь приоритет. Task release MUST NOT
обходить change hold; release всего change MUST NOT снимать task-specific hold;
повторная adoption MUST сохранять существующие ограничения.

#### Scenario: Задача материализована под hold
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-l1-adoption-held-change; command=cargo test --locked -p metadata --lib adoption_holds_the_change_and_a_task_specific_hold_survives_change_release -->
- **WHEN** change принят с неполной execution configuration
- **THEN** adopted task создаётся held и не dispatch-eligible
- **AND** повторная adoption не создаёт вторую задачу и не снимает hold

#### Scenario: Change hold против task release
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-l1-change-hold-blocks-claim; command=cargo test --locked -p metadata --lib change_hold_again_does_not_rewrite_task_state_and_a_task_hold_survives -->
- **WHEN** задача release, но change остаётся held
- **THEN** задача не запускается

#### Scenario: Task hold переживает release change
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-l1-task-hold-survives-release; command=cargo test --locked -p metadata --lib adoption_holds_the_change_and_a_task_specific_hold_survives_change_release -->
- **WHEN** задача имеет task-specific hold, а затем release выполняется для всего change
- **THEN** задача остаётся held до отдельного task release

### Requirement: Release и eligibility независимы, enforcement обязателен
<!-- id: REQ-SDEL-005 -->

Release (durable `held|released`) MUST быть независим от task lifecycle,
execution intent и динамически вычисляемой eligibility. Released task MAY
ожидать DAG dependencies, runtime availability, execution slot, scheduled
start, budget, configuration resolution и актуальные полномочия. Проверка
release MUST выполняться не только в dispatch sweep, но и на авторитетной
границе claim/run creation, с учётом pending intents, конкурентных
controller, повторной adoption и crash recovery. Release всего change MUST NOT
требовать повторного человеческого release после выполнения каждой
зависимости.

#### Scenario: Held task не запускается
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-l1-held-task-no-run; command=cargo test --locked -p server a_held_task_cannot_be_claimed_or_start_a_run_until_a_person_releases_it -->
- **WHEN** adopted task имеет durable hold
- **THEN** ни один dispatch path не создаёт Run и не делает model call

#### Scenario: Released task ждёт DAG
- **WHEN** задача released, но её зависимость не завершена
- **THEN** eligibility показывает ожидание зависимости
- **AND** после завершения зависимости задача становится eligible без нового release

### Requirement: Auto-release определяется execution start policy
<!-- id: REQ-SDEL-006 -->

Auto-release MUST определяться утверждённой execution start policy и MUST NOT
связываться со Strict/Standard Autonomy. Strict Control MAY автоматически
запускать принятые задачи, сохраняя предусмотренные human gates во время
исполнения. Standard Autonomy MUST NOT отменять явный hold. Auto execution
intent MUST считаться полноценной конфигурацией; отсутствие Full Pin само по
себе MUST NOT означать неполную конфигурацию. Агент MUST NOT снимать
обязательный hold или расширять разрешения. Контракт MUST определять повторный
release, изменение конфигурации до claim и hold/revoke после создания intent;
hold будущих задач MUST NOT отменять уже выполняющийся Run.

Повторный release MUST быть идемпотентен. Hold до claim MUST блокировать запуск.
Hold при уже созданном pending intent MUST либо инвалидировать intent, либо
блокировать его на authoritative claim/run boundary. Изменение execution
configuration до claim MUST исключать использование устаревшего intent через
существующие generation/fencing mechanisms. Hold после успешного claim MUST NOT
автоматически отменять уже начатый Run.

#### Scenario: Strict совместим с auto-release
- **WHEN** Strict Control и execution start policy разрешают auto-release
- **THEN** задача запускается автоматически, а human gates во время Run сохраняются

#### Scenario: Standard не обходит hold
- **WHEN** задача имеет явный hold при Standard Engineering Autonomy
- **THEN** задача не запускается до release

#### Scenario: Hold после pending intent
- **WHEN** pending intent уже создан, затем задача или change переводится в held
- **THEN** intent не получает lease и не создаёт Run

#### Scenario: Hold после claim
- **WHEN** успешный claim уже произошёл, затем устанавливается hold
- **THEN** уже начатый Run продолжается, а новый Run не создаётся

### Requirement: Execution configuration типизирована
<!-- id: REQ-SDEL-007 -->

Платформа MUST различать requested execution intent, resolved effective
configuration и immutable Run execution configuration. Она MUST переиспользовать
существующие S3 contracts и enforcement. Change-level execution configuration
MUST наследовать repository defaults; task-level настройки MAY только сужать
конфигурацию. Отдельные независимо редактируемые advisor/deadline/budget поля
MUST NOT вводиться. Дополнительные overrides MUST соответствовать существующему
authorization contract и MUST NOT ослаблять обязательные ограничения. Full Pin
MUST однозначно задавать stable identities и versions; silent fallback MUST
отсутствовать. Новые execution pins MUST быть typed fields; `skill_tags`
остаются компетенциями и legacy-совместимостью. Исторические Run configuration
MUST NOT изменяться.

Допустимое сужение MUST быть только: Auto → Partial/Full при наличии
полномочий; Partial → Full с сохранением закреплённого `profile_id@version`;
Full → тот же Full. Замена закреплённых identity/version и переход к менее
ограниченной конфигурации MUST быть запрещены. Платформа MUST различать
отсутствие task override, наследуемое значение и явно заданный Auto; отсутствие
legacy pin MUST NOT разрешать ослабить inherited Full Pin.

#### Scenario: Change-level конфигурация
- **WHEN** change задаёт Full Pin, а задача не задаёт override
- **THEN** resolved configuration и Run используют закреплённые identity/version

#### Scenario: Partial → Full
- **WHEN** task-level override расширяет Partial до Full с тем же profile identity/version
- **THEN** конфигурация принимается

#### Scenario: Full → Auto запрещён
- **WHEN** task-level override пытается заменить Full на Auto или другой deployment
- **THEN** изменение отклоняется

### Requirement: Legacy pins интерпретируются однозначно
<!-- id: REQ-SDEL-008 -->

Без пинов конфигурация MUST интерпретироваться как Auto; только profile —
как Partial; profile и deployment — как Full. Некорректная комбинация MUST
блокироваться. Legacy Partial MUST NOT интерпретироваться как Full. Если
одновременно присутствуют typed configuration и legacy pins, MUST
существовать единственная авторитетная семантика; конфликтующие значения MUST
блокировать dispatch и MUST NOT игнорироваться молча.

#### Scenario: Legacy Partial
- **WHEN** задача содержит только legacy profile pin
- **THEN** конфигурация читается как Partial, а deployment разрешается штатно

#### Scenario: Конфликт typed и legacy
- **WHEN** typed Full Pin и legacy pins задают разные deployment
- **THEN** dispatch блокируется с названной причиной конфликта

### Requirement: Migration не разблокирует исторические задачи
<!-- id: REQ-SDEL-009 -->

Миграция и redeploy MUST NOT объявлять исторические задачи released без
проверки их состояния и происхождения; историческая строка без нового hold
MUST оставаться в состоянии «hold не применялся» (`NULL`), а не получать
`released` безусловным backfill. Они MUST NOT разблокировать cancelled
tasks, blocked tasks, задачи без обязательного trace, задачи с неопределённым
SDC target, отозванными полномочиями или невалидными execution pins. Migration
MUST NOT переписывать исторические approvals, MR, evidence и runs.
Acceptance MUST включать реальные исторические состояния, pending intents и
конкурентный dispatch.

Mixed-version rollout MUST NOT позволять старому controller обходить release
gate нового server: сервер MUST фильтровать held tasks/intents и отклонять Run
creation и claim на authoritative boundary. Pending intents предыдущей версии
MUST NOT обходить новые ограничения. Новый adoption lifecycle MUST NOT
активироваться до подтверждённой совместимости развёрнутых компонентов.

#### Scenario: Redeploy не запускает blocked
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-l1-cancelled-stay-blocked; command=cargo test --locked -p server an_intent_of_a_cancelled_done_or_blocked_task_is_never_leased -->
- **WHEN** после миграции существует blocked или cancelled задача
- **THEN** она остаётся неисполнимой
- **AND** новый Run не создаётся

#### Scenario: Старый controller и новый hold
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-l1-old-controller-hold; command=cargo test --locked -p server a_held_task_cannot_be_claimed_or_start_a_run_until_a_person_releases_it -->
- **WHEN** controller старой версии пытается создать Run для held task
- **THEN** server отклоняет Run creation, и новый Run не появляется

#### Scenario: Pending intent предыдущей версии
<!-- acceptance: required -->
<!-- verify: context=ci/sdel-l1-pending-intent-held; command=cargo test --locked -p server a_change_hold_keeps_undispatched_tasks_and_pending_intents_away_from_the_controller -->
- **WHEN** pending intent создан до включения нового release contract
- **THEN** он не получает lease, пока его change/task held

### Requirement: Eligibility объясняется единообразно
<!-- id: REQ-SDEL-010 -->

Платформа MUST предоставлять единое авторитетное объяснение для REST, MCP, UI и
controller: разрешён ли release, какой execution intent задан, какой
profile/deployment разрешён или закреплён, какие условия препятствуют
dispatch, какие ограничения временные и требуется ли Owner Action. Объяснение
MUST различать requested, resolved и фактическую Run configuration и MAY
показывать несколько одновременно действующих блокеров. Enforcement MUST NOT
подменяться UI-проверкой. Managed write execution MUST требовать repository
change trace: REST/MCP MUST отклонять или объяснять задачу, которая не сможет
dispatch-иться, вместо принятия и бесконечного структурного retry controller'а.
Фиктивный repository change MUST NOT создаваться.

#### Scenario: Несколько блокеров
- **WHEN** задача held и ждёт зависимость
- **THEN** eligibility показывает оба блокера и необходимое действие владельца

#### Scenario: Задача без trace
- **WHEN** REST/MCP получает managed write task без repository change trace
- **THEN** операция отклоняется или возвращает названную причину неисполнимости
- **AND** controller не получает структурно невалидный intent
