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

#### Scenario: Каталог не смог разобрать профиль deployment
- **WHEN** профиль deployment (skills, history, masking) не проходит разбор текущей версией сервера или контроллера, например из-за поля, которого эта версия не знает
- **THEN** deployment объявляется непригодным с причиной configuration и именем поля, и диагностика task показывает это
- **AND** Job не запускается с этим deployment без его профиля

#### Scenario: Сотня одинаковых подтверждений Job — одно событие
- **WHEN** sweep повторно подтверждает ту же живую operation тем же кодом стадии без нового прогресса
- **THEN** история task содержит одно событие с последним last progress, а не по записи на каждый тик
- **AND** новый код стадии, новая попытка или обновившийся last progress пишут новое событие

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

### Requirement: Вход запроса к модели укладывается в бюджет до отправки
<!-- id: REQ-MAR-006 -->
Перед каждым model POST coding/explore/propose/advisor MUST измерять итоговый запрос: messages, tools schemas и output reserve — отдельно от usage, который сообщает provider. Когда оценка входа превышает верхнюю отметку, worker MUST одним шагом заменять старые завершённые read-only результаты указателями, пока оценка не опустится до нижней отметки; между такими шагами запрос MUST только дописываться в конец. Если после сжатия обязательная часть не помещается под верхнюю отметку, worker MUST отказать до POST с типизированной причиной. Обязательная часть — действующие instructions, задача, pins, pending side effects, последние ошибки и незавершённые пары tool-call/result. Сжатие MUST менять только копию запроса: история цикла, checkpoint и журнал MUST хранить исходные результаты, summary MUST NOT подменять raw evidence. Отметки — поля deployment; значения по умолчанию записываются в `design.md` (D5).

#### Scenario: Длинная история перед следующим POST
- **WHEN** оценка входа следующего запроса превышает верхнюю отметку
- **THEN** worker одним шагом заменяет старые завершённые read-only результаты указателями до нижней отметки, сохраняя обязательную часть, либо отказывает до POST с типизированной причиной, если обязательная часть не помещается
- **AND** следующие запросы до нового превышения начинаются побайтно с предыдущего запроса, а журнал показывает размеры частей, число заменённых результатов и usage provider, когда он сообщён

#### Scenario: Restart после сжатия
- **WHEN** продолжение загружает сохранённый checkpoint
- **THEN** восстанавливаются исходные результаты, sources, cursor, pins и незавершённые calls, а сжатие повторяется по тем же отметкам
- **AND** подтверждённый внешний side effect не исполняется повторно ради восстановления контекста

### Requirement: Инструменты возвращают точные ограниченные наблюдения
<!-- id: REQ-MAR-009 -->
Read-only tools MUST возвращать ограниченные наблюдения с immutable source и метаданными продолжения (path, SHA, lines, total, truncated, cursor), сформированные до сериализации, а не обрезкой произвольного JSON. Повторное pinned read-only наблюдение MAY заменяться в запросе ссылкой на первое, только если вызов снова прошёл живую проверку прав; mutable status, Gate, policy и branch resolution MUST NOT считаться свежими по повтору. Повторяющийся общий контекст working agreement MUST храниться полностью в первом результате; все scoped rules MUST сохраняться.

#### Scenario: Большой файл и поиск не помещаются в ответ
- **WHEN** агент запрашивает символ/диапазон immutable source либо bounded результаты поиска
- **THEN** получает пригодный excerpt/hits с path/SHA/lines/total/truncated/cursor и способом продолжить
- **AND** полезный фрагмент и metadata не заменяются prefix clipping произвольного JSON

#### Scenario: Повторное чтение pinned source после revoke
- **WHEN** агент повторно запрашивает observation immutable source после изменения прав
- **THEN** live authorization выполняется до выдачи observation, и запрещённый доступ отказывается независимо от прежнего результата
- **AND** source identity/hash сохраняется для разрешённого чтения; mutable branch/status/Gate/policy заново разрешаются или читаются

### Requirement: Расход и цена запросов учитываются без потерь
<!-- id: REQ-MAR-010 -->
Deployment MUST объявлять режим prompt cache конкретного пути provider/proxy/adapter: automatic, explicit, unsupported или unknown; режим не выводится из model slug. Ключ кэша provider включает `messages`, `tools` и `tool_choice`, поэтому запрос MUST сохранять их между раундами неизменными, кроме дописывания сообщений (форма запроса — REQ-HTE-002). Original provider usage и его нормализация (total input, cache read, cache write, uncached, output) MUST доходить от provider через gateway до ledger и REST/MCP/UI. Cached input, уже входящий в total input, MUST NOT учитываться повторно; повтор receipt с тем же request key MUST NOT удваивать расход; поле, которого provider не сообщил, MUST оставаться unknown, а не нулём. Стоимость, которую сообщает сам provider (например, `credit`), MUST сохраняться как reported cost в единицах provider с источником `provider_usage`; в деньги она переводится только при известном тарифе с currency и версией, иначе money остаётся unknown. Стоимость run'а, который завершила платформа, MUST собираться из receipts его запросов.

#### Scenario: Повторный prompt использует возможности конкретного deployment
- **WHEN** повторяется model request с неизменными `tools`, `tool_choice` и началом `messages` через настроенный provider/proxy
- **THEN** gateway соблюдает объявленный cache mode и для explicit передаёт поддержанные настройки
- **AND** cache hit/miss подтверждается provider usage либо остаётся unknown; смена instructions, tools, permissions или model меняет prefix и не сохраняет stale policy ради экономии

#### Scenario: Proxy потерял cache counters
- **WHEN** upstream сообщает cache read/write/miss и стоимость, а промежуточный transport не передаёт часть полей
- **THEN** учёт различает original, normalized, reported и unknown и показывает пробел на пути provider → gateway → ledger → REST/MCP/UI
- **AND** cached input не суммируется дважды, retry receipt с тем же request key не удваивает расход, неизвестная цена не становится нулевой

#### Scenario: Стоимость сравнивается по принятому результату
- **WHEN** выбираются defaults tools/masking/compaction/cache для managed roles
- **THEN** paired benchmark на одинаковых задачах и закреплённых model/profile/tool версиях сравнивает качество, latency и стоимость когорты — сумму reported cost всех её запросов, включая failed attempts и retries, — на число принятых результатов
- **AND** при нуле принятых результатов метрика не выдаётся за стоимость успешного результата, unknown cost показывается отдельно, процент экономии не обещается без baseline

### Requirement: Worker останавливает бесполезное продолжение
<!-- id: REQ-MAR-011 -->
Worker MUST применять закреплённые profile limits по model rounds и tool calls и MUST останавливаться до следующего платного POST при повторах без изменения phase/source/evidence/publication. Retry MUST NOT обнулять накопленный расход цепочки по rounds и tool calls; provider wait, допустимый reconcile и восстановление source MUST NOT считаться бесполезным повтором. Стенное время цепочки повторов MUST NOT быть причиной остановки или урезания срока повтора: срок повтора и его границы задаёт capability `run-time-limits` (REQ-RTL-001…003), цепочку ограничивает `max_attempts` профиля.

#### Scenario: Повторения не меняют состояние работы
- **WHEN** worker достигает закреплённого profile limit по rounds/calls либо повторяет действия без прогресса phase/source/evidence/publication
- **THEN** следующий платный POST останавливается с долговечной причиной, spent/remaining budget и допустимым next action
- **AND** retry не обнуляет cumulative chain accounting, а provider wait, допустимый reconcile и восстановление source не объявляются автоматически бесполезным повтором

### Requirement: Proposal исправляется точечно
<!-- id: REQ-MAR-012 -->
Proposal validation MUST сообщать локализованные проблемы и missing sources. Worker MUST отправлять bounded patch с expected candidate hash в существующий validation/publication service, а сервис MUST восстанавливать и повторно проверять полный кандидат и source ledger, не создавая второй slug/MR. Схема repair, которую получает модель, MUST совпадать с типом, который принимает сервис.

#### Scenario: Proposal требует дочитать один источник
- **WHEN** proposal validation возвращает source_not_seen или локальную ошибку для текущего candidate
- **THEN** ответ локализует проблему и missing source по immutable path/SHA/range, когда он известен; worker читает необходимое и отправляет bounded patch/section update с expected candidate hash
- **AND** existing service проверяет весь восстановленный candidate и source ledger, сохраняет непричастные разделы и прежний MR/slug, отказывает stale base и находит прежний результат после lost response без новой publication
<!-- acceptance: required -->
<!-- verify: context=ci/managed-proposal-repair; command=cargo test --locked -p server tests::proposals_tests::proposal_repair_ -- --nocapture -->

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

### Requirement: Брошенный created Run не остаётся вечным и не держит прав
<!-- id: REQ-MAR-013 -->
Платформа MUST переводить Run в статусе `created`, никогда не стартовавший и старший установленного порога, в терминальный статус с событием в истории задачи и MUST отзывать его grant. Run за живым intent (run_created/job_created со свежим lease или ожиданием capacity) MUST NOT быть завершён этим переводом; повтор sweep MUST быть идемпотентным.

#### Scenario: Суточный created Run убран
- **WHEN** sweep находит Run в `created` старше порога без живого intent
- **THEN** Run переходит в терминальный статус с finished_at, его grant отозван, история задачи содержит событие
- **AND** Run моложе порога или Run за живым intent не тронуты

#### Scenario: Restart между sweep не дублирует работу
- **WHEN** sweep прерывается и запускается снова
- **THEN** уже переведённый Run не переводится второй раз, и grant не отзывается повторно

### Requirement: Бюджет модели задан явно
<!-- id: REQ-MAR-014 -->
Coding-профиль MUST задавать max_model_rounds и max_tool_calls явно; их отсутствие MUST быть валидационным отказом с именем поля, а не молчаливым дефолтом воркера. Задача MAY пинить лимиты поверх профиля, и попытка MUST исполнять пин; Run MUST показывать действующий бюджет и его источник.

#### Scenario: Профиль без явного бюджета не принимается
- **WHEN** оператор сохраняет coding-профиль без max_model_rounds
- **THEN** валидация отказывает с причиной configuration и именем поля
- **AND** существующие профили, работающие на дефолте, получают диагностику, а не тихо продолжают

#### Scenario: Задача пинит свой бюджет
- **WHEN** задача объявляет лимит раундов, отличный от профиля
- **THEN** попытка исполняет пин задачи, и Run показывает оба значения с их источниками

### Requirement: Цикл правок имеет обратную связь компиляции
<!-- id: REQ-MAR-015 -->
Coding-стадия worker MUST предоставлять bounded инструмент проверки компиляции — фиксированный whitelisted вызов без shell/interpreter — с усечённым выводом, и ProcessDefinition MAY требовать его вызов каждые N правок. Отказ инструмента по allowed_commands MUST записываться в журнал Run с именем команды и текстом отказа, не только как ok:false.

#### Scenario: Компиляция внутри цикла
- **WHEN** модель в coding-стадии вызывает проверку компиляции
- **THEN** воркер исполняет закреплённую команду, и усечённый вывод виден в контексте модели и журнале
- **AND** вывод ограничен существующим лимитом bytes

#### Scenario: Отказ команды не молчит
- **WHEN** команда отвергается политикой allowed_commands
- **THEN** журнал Run содержит имя команды и текст отказа
- **AND** модель видит причину отказа в своём контексте

### Requirement: Исчерпанный бюджет эскалируется и продолжает, а не начинается с нуля
<!-- id: REQ-MAR-016 -->
Попытка, остановленная по исчерпанию model-round бюджета без терминального результата, MUST эскалировать не более одного раза на профиль с более сильной моделью и поднятым бюджетом; новая попытка MUST восстанавливать workspace и состояние из лучшего checkpoint цепочки, и история MUST сохранять причину остановки как честный факт.

#### Scenario: Бюджет исчерпан без результата
- **WHEN** coding-попытка тратит весь бюджет раундов, не достигнув терминального исхода
- **THEN** цепочка резервирует одну эскалацию на более сильный профиль с поднятым бюджетом
- **AND** второе исчерпание завершает цепочку с сохранённой причиной

#### Scenario: Продолжение с checkpoint
- **WHEN** эскалированная попытка стартует
- **THEN** её workspace и контекст восстанавливаются из лучшего checkpoint цепочки, и locate не собирает заново уже собранное
- **AND** история показывает остановленную попытку и продолжение раздельно

### Requirement: Вне Run внешнее MCP закрепляется грантом
<!-- id: REQ-MAR-019 -->
Платформа MUST позволять уполномоченному человеку выдать грант, scope которого закрепляет конкретные внешние MCP подключения версией и набором tools. Выбор подключения или инструмента, сделанный моделью либо upstream, MUST NOT приниматься за разрешение. Для вызывающего без Agent Run `tools/list` MUST показывать ровно закреплённые в scope инструменты, а отсутствие разрешения MUST быть явной диагностикой, а не пустым списком. Proxy MUST на каждом вызове проверять живое состояние гранта (существование, отсутствие отзыва, срок) и соответствие подключения и версии закреплённым в scope, отказывая до внешнего запроса. Новая версия каталога MUST NOT расширять уже выданный scope; несовместимая смена MUST диагностироваться без применения. Scope, ссылающийся на подключение чужой организации, отсутствующее подключение или отсутствующую версию, MUST быть отвергнут при выдаче. Upstream MUST получать только credential этого подключения; платформенный грант MUST NOT пересылаться upstream. Timeout внешней записи MUST оставаться `unknown` до разрешимого reconcile.

#### Scenario: Агент без Run видит и вызывает разрешённый инструмент
- **WHEN** внешний агент без Agent Run обращается к `POST /mcp` с грантом, закрепляющим подключение и tools
- **THEN** `tools/list` содержит ровно закреплённые инструменты, а вызов идёт через тот же прокси с credential этого подключения
- **AND** вызов записывается с connection/version/tool и вердиктом policy, а результат модели остаётся ограниченным и маскированным

#### Scenario: Модель просит инструмент вне scope
- **WHEN** модель называет подключение, которого нет в scope гранта, либо tool вне закреплённого набора
- **THEN** proxy отказывает до внешнего запроса, и upstream не вызывается

#### Scenario: Каталог подключения получил новую версию
- **WHEN** probe или оператор публикует новую версию подключения с другим набором tools или другим `discovered_tools`
- **THEN** уже выданный scope продолжает разрешать закреплённую в нём версию, а новые tools не становятся доступны
- **AND** несовместимая смена диагностируется, а не применяется к выданному scope молча

#### Scenario: Грант отозван после успешного вызова
- **WHEN** грант отозван или истёк после успешного внешнего call, и агент пробует следующий
- **THEN** proxy отказывает до upstream, история первого call сохраняется и не раскрывает secret

#### Scenario: Выдача scope с чужим или несуществующим подключением
- **WHEN** человек выдаёт грант, scope которого ссылается на подключение чужой организации, отсутствующее подключение или отсутствующую версию
- **THEN** выдача отвергается с причиной, и ни один вызов по этому гранту не становится возможен

### Requirement: Human approval продолжает исполнение через существующий checkpoint recovery
<!-- id: REQ-MAR-021 -->
После регистрации человеческого approval для `human_gate`/`escalate` evaluation платформа MUST попытаться продолжить исполнение через существующий механизм checkpoint recovery (`agent-checkpoint-recovery` → `resume_checkpoint`), не создавая параллельный continuation protocol и не требуя второго подтверждения при достаточных условиях. Продолжение MUST быть идемпотентным: повторный approval или повторный вызов не создаёт второй recovery event, второй continuation Run или второй Job. Approval и recovery-запрос MUST фиксироваться согласованно, чтобы сбой после регистрации approval не терял разрешённое продолжение.

Перед запросом continuation платформа MUST проверить: Run ждёт человека (`waiting_human`); approval относится к конкретному action и `facts_hash`; есть опубликованный, не истёкший checkpoint с `task_prompt`; execution configuration соответствует S3 (закреплённые profile/deployment и версии доступны и ready); остаток deployment-бюджета допускает продолжение; задача не завершена и не отменена; нет конкурирующего исполнения. Fencing, ownership и CAS существующего recovery MUST оставаться единственным арбитром гонки. Continuation Run MUST наследовать закреплённые `deployment_version` и advisor pins, а также attempts и budget, и MUST NOT повторять подтверждённые side effects.

Если безопасное продолжение невозможно, approval MUST сохраняться, одобренная evaluation MUST NOT снова показываться как pending, новая attempt MUST NOT запускаться автоматически, а причина блокировки и допустимое Owner Action MUST быть видимы. Отозванные полномочия MUST NOT восстанавливаться; использованный бюджет MUST NOT обнуляться; приблизительная deployment quota MUST NOT выдаваться за строгую гарантию. Существующие checkpoint, fencing, authorization, acceptance и human-only merge gates MUST сохраняться.

#### Scenario: Approval запускает существующий recovery один раз
- **WHEN** человек одобряет evaluation у Run в `waiting_human`, есть подходящий опубликованный checkpoint, конфигурация и бюджет достаточны
- **THEN** платформа запрашивает один `agent-checkpoint-recovery` для этого checkpoint
- **AND** повторный approval не создаёт второй запрос, Run или Job

#### Scenario: Нет пригодного checkpoint
- **WHEN** approval зарегистрирован, но опубликованного совместимого checkpoint нет
- **THEN** approval сохраняется, новая attempt не стартует, а причина и Owner Action видимы
- **AND** evaluation не показывается снова как pending

#### Scenario: Конфигурация изменилась
- **WHEN** закреплённые profile/deployment или их версии больше не доступны либо не ready
- **THEN** continuation блокируется с причиной, без подбора другой конфигурации

#### Scenario: Бюджет или attempts исчерпаны
- **WHEN** оставшийся deployment-бюджет не допускает продолжение или ограничение attempts не позволяет новую попытку
- **THEN** continuation не запускается, approval сохраняется, использованный бюджет не обнуляется

#### Scenario: Полномочия отозваны
- **WHEN** полномочия исполнителя или человека отозваны после approval
- **THEN** continuation отклоняется действующей authorization-проверкой, а не пином или approval

#### Scenario: Два controller одновременно
- **WHEN** два controller получают один recovery event
- **THEN** существующий fence/CAS допускает ровно один continuation Run и Job

#### Scenario: Потерян ответ после approval
- **WHEN** ответ API потерян после фиксации approval
- **THEN** повтор возвращает то же approval и не создаёт второй recovery event
- **AND** подтверждённый side effect не повторяется

#### Scenario: UI различает состояния
- **WHEN** approval зарегистрирован, continuation запрошен, исполнение возобновлено или заблокировано
- **THEN** UI показывает соответствующее состояние и конкретную причину блокировки
