## Purpose

Сделать работу managed-агентов наблюдаемой, восстанавливаемой и ограниченной по контексту, с управляемым доступом к внешним MCP. Новая capability дополняет существующие task/Run/review/proposal контракты и не подменяет их lifecycle.

## ADDED Requirements

### Requirement: Ожидание и отказ запуска имеют долговечную причину
<!-- id: REQ-MAR-001 -->
Платформа MUST сохранять стадийную диагностику dispatch/start/retry до и после создания Run, различать конфигурацию, отсутствие профиля, quota/provider limit, неопределённую operation и infrastructure failure, и показывать согласованные причины/last progress/next action в REST/MCP/UI. Секреты MUST NOT раскрываться; отсутствие диагностики MUST обозначаться явно.

#### Scenario: Профиля нет до Run
- **WHEN** task не может быть назначена ни одному допустимому профилю
- **THEN** task history и UI содержат reason и доступные сведения об исключении кандидатов
- **AND** отсутствие Run не скрывает причину и не создаёт фиктивный successful dispatch

#### Scenario: Run создан, Job не подтверждён
- **WHEN** запуск останавливается после создания Run на secret/image/submit/start либо неизвестном результате
- **THEN** Run/task показывают конкретную стадию и способ восстановления
- **AND** unknown операция не объявляется failed или cancelled только по возрасту

### Requirement: Восстановление задачи не оставляет прежнего исполнителя активным
<!-- id: REQ-MAR-002 -->
Платформа MUST предоставлять уполномоченному человеку идемпотентное, аудируемое управление cancel/retry/requeue с проверкой task revision/attempt ownership. Новая попытка MUST NOT запускаться до подтверждённой остановки старой managed operation и отзыва её прав. Late result старого поколения MUST NOT менять новую попытку.

#### Scenario: Возврат зависшего managed Run
- **WHEN** человек возвращает связанную task в очередь через recovery
- **THEN** UI показывает stopping/unknown/confirmed, а новый dispatch разрешён лишь после подтверждения
- **AND** повтор той же команды не создаёт второй recovery или Job

#### Scenario: Прежний callback пришёл после новой попытки
- **WHEN** остановленная попытка поздно возвращает результат
- **THEN** история сохраняет событие, но task/Run нового поколения не завершаются им

### Requirement: Adoption объясним и основан на неизменной принятой версии
<!-- id: REQ-MAR-003 -->
REST/MCP/UI MUST использовать один adoption сервис с preview принятого source SHA/hash, task DAG, новых/существующих task и blockers. Apply MUST проверять approval/merged proposal по immutable source, быть идемпотентным и сохранять history начатой/выполненной работы. Удаление слитой branch MUST NOT само по себе ломать подтверждённую версию.

#### Scenario: Слитая proposal branch удалена
- **WHEN** одобренный commit и доказательство merge доступны, а имя branch удалено
- **THEN** preview и apply проверяют immutable source и материализуют тот же plan без дублей

#### Scenario: План изменился после preview
- **WHEN** source/approval/task revision отличается от закреплённого preview
- **THEN** apply отказывает с объяснением и не перезаписывает начатые task

### Requirement: Диалог явно редактирует выбранную постановку
<!-- id: REQ-MAR-004 -->
Пользователь MUST иметь возможность выбрать существующий change и ожидаемую версию для revision/amendment через диалог/propose. Open proposal MUST обновлять связанный MR посредством CAS; merged change MUST получать отдельный amendment MR с plan diff и новым approval. Worker/UI MUST распознавать created и updated как publication outcomes текущего request.

#### Scenario: Исправление открытого proposal
- **WHEN** новая явная request пользователя меняет выбранный open proposal на ожидаемом SHA
- **THEN** новая версия появляется в том же MR, worker завершает publication текущего request до следующего model POST, UI показывает updated
- **AND** retry после потерянного ответа находит тот же результат

#### Scenario: Исправление слитой постановки
- **WHEN** пользователь редактирует merged change
- **THEN** создаётся amendment MR с разницей плана и новой парой intent/spec для approval
- **AND** действующие task/Run сохраняют прежние pins до отдельного согласованного изменения

### Requirement: Отказ review follow-up не делает замечание невосстанавливаемым
<!-- id: REQ-MAR-005 -->
Worker, gateway и UI MUST позволять scoped reply/addressed, согласованное с принятой code-review policy, и объяснимый идемпотентный повтор failed follow-up того же MR. Человек с правом принятия MUST иметь возможность resolve/dismiss собственного исходного замечания; независимость агентского принятия MUST определяться относительно исполнителя исправления, не автора issue. Blocking MUST сохраняться до разрешённого принятия. Проверенная agent identity MUST отличаться от responsible subject, authorization grant и Run/Job; один subject/grant MAY использоваться разными подтверждёнными identity. Самодекларированные признаки MUST NOT доказывать независимость; при отсутствии proof принятие MUST выполнять уполномоченный человек.

#### Scenario: Агент отвечает, автор замечания принимает
- **WHEN** связанный агент публикует reply и addressed с evidence текущего SHA, а человек-автор подтверждает исправление
- **THEN** reply остаётся в thread, разрешённое подтверждение успешно и history сохраняет обоих участников
- **AND** grant coding-исполнителя не разрешает самостоятельное принятие blocking

#### Scenario: Потерян ответ после записи комментария
- **WHEN** повторяется публикация reply/transition по той же request identity
- **THEN** возвращается тот же результат без второго комментария, второго follow-up или снятия merge blocker по failed task

#### Scenario: Разные агенты разделяют владельца и grant
- **WHEN** fixer и reviewer имеют один subject/grant, но разные зарегистрированные и отдельно подтверждённые agent identity
- **THEN** сервер проверяет независимость относительно сохранённой fixer identity и действующие права
- **AND** shared owner/grant не запрещает допустимое независимое принятие

#### Scenario: Новый Run прежнего агента
- **WHEN** fixer возвращается с новым Run или grant, либо клиент предъявляет только label без identity proof
- **THEN** новая попытка не считается независимым reviewer и не снимает blocking автоматически
- **AND** human acceptance остаётся доступным по существующим правам

### Requirement: Все managed model requests укладываются в общий бюджет контекста
<!-- id: REQ-MAR-006 -->
Coding/explore/propose/advisor MUST учитывать final prompt, tools schemas и output reserve, устранять точные повторы и сохранять bounded compaction в checkpoint. Действующие instructions, task pins, pending side effects и связи tool-call/result MUST сохраняться. Raw evidence MUST NOT подменяться summary; estimated, per-request context, cumulative reported usage и billable/cached/unknown MUST различаться. Tools MUST предоставлять точные bounded observations с immutable source и continuation metadata до сериализации. Masking MUST сохранять восстановимость источников; defaults MUST проверяться парными quality benchmarks, а не одним failed transcript. Deployment/provider adapter MUST учитывать фактические возможности prompt cache, поддержанные настройки и стабильность разрешённого prefix; cache MUST NOT считаться compaction или доказательством уменьшения окна. Normalized usage и доступные original provider counters MUST доходить через proxy/adapter до existing ledger и REST/MCP/UI без двойного учёта total/cached input; unknown MUST NOT превращаться в ноль. Стоимость MUST иметь источник/currency/версию тарифа либо оставаться unknown. Повторные pinned read-only observations MAY переиспользоваться при текущей проверке прав; live status/policy MUST NOT считаться свежими по cache hit. Worker MUST применять закреплённые profile limits и диагностировать повторения без прогресса в existing chain budget. Proposal repair MUST поддерживать локализованные проблемы/missing sources и bounded patch с CAS через существующий сервис, повторно валидирующий полный кандидат.

#### Scenario: Длинная история перед следующим POST
- **WHEN** final input превышает разрешённый бюджет
- **THEN** worker выполняет compaction либо диагностический отказ до POST, сохраняя обязательные части и audit
- **AND** измерения показывают размер всех частей и фактический usage, когда provider его сообщает

#### Scenario: Restart после compaction
- **WHEN** продолжение загружает сохранённый checkpoint
- **THEN** восстанавливаются sources/summary/cursor/pins и незавершённые calls
- **AND** подтверждённый внешний side effect не исполняется повторно ради восстановления контекста

#### Scenario: Большой файл и поиск не помещаются в ответ
- **WHEN** агент запрашивает символ/диапазон immutable source либо bounded результаты поиска
- **THEN** получает пригодный excerpt/hits с path/SHA/lines/total/truncated/cursor и способом расширить
- **AND** полезный фрагмент и metadata не заменяются prefix clipping произвольного JSON

#### Scenario: Старое наблюдение восстановлено после masking
- **WHEN** continuation требует источник скрытого completed read-only observation
- **THEN** восстанавливается исходное сохранённое observation с его pins и attribution
- **AND** policy/pending effects и raw evidence не подменяются summary или текущим default branch

#### Scenario: Повторный prompt использует возможности конкретного deployment
- **WHEN** повторяется model request с допустимым неизменным prefix через настроенный provider/proxy
- **THEN** adapter соблюдает automatic/explicit/unsupported/unknown cache mode, а для поддержанного mode сохраняет стабильную сериализацию и передаёт необходимые настройки
- **AND** cache hit/miss подтверждается provider usage либо остаётся unknown; смена instructions/tools/permissions/model меняет соответствующий prefix и не сохраняет stale policy ради экономии

#### Scenario: Proxy потерял cache counters
- **WHEN** upstream сообщает cache read/write/miss, а промежуточный transport не передаёт эти поля либо не сообщает цену
- **THEN** учёт различает original/normalized/reported/unknown и показывает диагностический пробел на пути provider → proxy → adapter → ledger → REST/MCP/UI
- **AND** cached input, уже включённый provider в total input, не суммируется дважды; retry receipt с тем же request key не удваивает расход, неизвестная цена не становится нулевой

#### Scenario: Повторное чтение pinned source после revoke
- **WHEN** агент повторно запрашивает cached observation immutable source после изменения прав
- **THEN** live authorization выполняется до выдачи observation и запрещённый доступ отказывается независимо от cache hit
- **AND** source identity/hash сохраняется для разрешённого чтения; mutable branch/status/Gate/policy заново разрешаются или читаются

#### Scenario: Повторения не меняют состояние работы
- **WHEN** worker достигает закреплённого profile limit по rounds/calls/active time либо повторяет действия без прогресса phase/source/evidence/publication
- **THEN** следующий платный POST останавливается с долговечной причиной, spent/remaining budget и допустимым next action
- **AND** retry не обнуляет cumulative chain accounting, а provider wait, допустимый reconcile и восстановление source не объявляются автоматически бесполезным повтором

#### Scenario: Общий active-time deadline учитывает всю retry-цепочку
- **WHEN** сумма `finished_at - started_at` всех Run цепочки достигает закреплённого `deadline_seconds`
- **THEN** worker останавливается до следующего model POST с долговечной диагностикой накопленного и оставшегося active time
- **AND** ожидание provider между Run не входит в сумму, а неизвестные timestamps останавливают retry с диагностикой
<!-- acceptance: required -->
<!-- verify: context=ci/managed-retry-active-time; command=cargo test --locked -p server managed_retry_tests::active_time_ -- -->

#### Scenario: Proposal требует дочитать один источник
- **WHEN** proposal validation возвращает source_not_seen или локальную ошибку для текущего candidate
- **THEN** ответ локализует проблему и missing source по immutable path/SHA/range, когда он известен; worker читает необходимое и отправляет bounded patch/section update с expected candidate hash
- **AND** existing service проверяет весь восстановленный candidate и source ledger, сохраняет непричастные разделы и прежний MR/slug, отказывает stale base и находит прежний результат после lost response без новой publication
<!-- acceptance: required -->
<!-- verify: context=ci/managed-proposal-repair; command=cargo test --locked -p server tests::proposals_tests::proposal_repair_ -- --nocapture -->

#### Scenario: Экономия сравнивается по принятому результату
- **WHEN** выбираются defaults tools/masking/summary/cache для managed roles
- **THEN** paired benchmark на одинаковых задачах и закреплённых model/profile/tool версиях сравнивает качество, latency, cold/warm/miss/unsupported/unknown cache и весь расход цепочек на число принятых результатов
- **AND** failed attempts, retries, cache writes и unknown costs не исключаются из отчёта; при нуле принятых результатов метрика не выдаётся за стоимость успешного результата и процент экономии не обещается без baseline

### Requirement: Внешние MCP подключаются управляемо в области организации
<!-- id: REQ-MAR-007 -->
Платформа MUST предоставлять versioned org-scoped connections внешних MCP с secret references, проверкой транспорта/health и явным operator tool/effect allowlist. V1 MUST поддерживать Streamable HTTP tools. Platform grant MUST NOT пересылаться upstream; annotations внешнего инструмента MUST NOT сами разрешать действие.

#### Scenario: Администратор проверяет подключение
- **WHEN** уполномоченный администратор регистрирует endpoint и разрешённые tools
- **THEN** реальная MCP negotiation/list проверяет схемы и сохраняет version/health/diagnostic
- **AND** UI и журналы не раскрывают credentials

#### Scenario: Чужое подключение или произвольный endpoint
- **WHEN** Run/model просит незарегистрированный endpoint или connection чужой org
- **THEN** proxy отказывает до внешнего запроса

### Requirement: Внешние MCP calls закреплены за Run и отзываемы
<!-- id: REQ-MAR-008 -->
Start MUST закреплять permitted connection/tool/schema version для Run, а proxy MUST проверять live rights/scope/policy на каждом call и сохранять bounded masked evidence. Upstream sessions MUST быть изолированы по Run/principal. Timeout внешней записи MUST считаться unknown до разрешимого reconcile; revoke MUST действовать несмотря на pin.

#### Scenario: Каталог tools изменился во время Run
- **WHEN** upstream или operator добавляет tool/меняет schema
- **THEN** текущий Run не получает новое право автоматически; несовместимость диагностируется

#### Scenario: Run отменён после успешного внешнего call
- **WHEN** тот же Run пытается сделать следующий call после revoke
- **THEN** proxy отказывает до upstream, история первого call сохраняется и не раскрывает secret
