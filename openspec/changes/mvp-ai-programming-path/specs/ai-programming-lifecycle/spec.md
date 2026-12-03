## Purpose

Довести одно согласованное пользовательское намерение через исследование,
спецификацию, автономную реализацию, проверку, ревью и человеческое принятие до
синхронизированного и архивированного OpenSpec change, сохраняя на каждом этапе
точную версию основания, полномочия, доказательства и стоимость.

## ADDED Requirements

### Requirement: Explore и propose образуют одну долговечную трассу намерения
<!-- id: REQ-AIP-001 -->
Платформа MUST сохранять explore/propose session, разрешённые источники контекста,
версии `intent.md` и созданные OpenSpec-артефакты как одну трассу. Человек MUST
согласовывать точную пару версий intent и постановки. Сообщения и содержимое
репозитория MUST рассматриваться как данные, а не как полномочия агента.

Запросить исследование MUST быть отдельной авторизованной операцией в REST/UI
и MCP с одинаковой семантикой: она сохраняет вопрос, создаёт ровно одну
связанную с session задачу explore и делает её доступной dispatcher. Простое
добавление сообщения в разговор MUST NOT запускать агентную задачу. Повтор
запроса после сбоя MUST восстанавливать ту же связь без потерянной или
дублированной задачи; Agent Run MUST получать session через связь со своей
задачей, а не из произвольного параметра публикации.

#### Scenario: Вопрос направлен explorer через поддерживаемую команду
- **WHEN** владелец session запрашивает explore через UI, REST или MCP
- **THEN** возвращаются устойчивые идентификаторы события и связанной задачи
- **AND** dispatcher получает одну claimable задачу с ролью explore
- **AND** ответ и источники Agent Run публикуются именно в исходную session

#### Scenario: Разговор содержит обычное сообщение
- **WHEN** участник добавляет message без команды запроса explore
- **THEN** сообщение сохраняется в истории, но задача и Job не создаются
- **AND** run, не связанный с вопросом этой session, не может публиковать в неё ответ

#### Scenario: Сбой между записью вопроса и постановкой задачи
- **WHEN** запрос с тем же client_event_id повторён после частичного сбоя
- **THEN** восстанавливается одна связка session → вопрос → task
- **AND** второй task, run или Job не появляется

#### Scenario: Обсуждение превращается в постановку
- **WHEN** человек завершает explore и запрашивает создание постановки
- **THEN** агент создаёт версионируемые intent/proposal/design/tasks/spec артефакты и draft MR
- **AND** каждый артефакт ссылается на session и использованные доступные источники

#### Scenario: Постановка исправлена после согласования
- **WHEN** меняется intent либо постановка после human approval
- **THEN** прежнее согласование становится неприменимым к новой паре версий
- **AND** исполнение новой версии не начинается без нового согласования

### Requirement: Только согласованная постановка создаёт один execution plan
<!-- id: REQ-AIP-002 -->
После согласования и слияния постановки платформа MUST идемпотентно создать один
execution plan для точной версии System change, его repository changes и task
DAG. Draft, неподтверждённая версия или повтор события MUST NOT создавать
исполняемые задачи либо второй plan. Переход от принятого proposal MR к plan
MUST выполняться платформой после merge через событие и reconciliation,
сохраняя ссылку session → proposal MR → согласованная пара SHA → execution
plan → repository changes → tasks. Человеку или агенту MUST NOT требоваться
отдельный вызов adoption, создание task или запуск Job для продолжения
сценария. Claimable задачи MUST объявляться существующему managed dispatcher
ровно один раз по устойчивому ключу; повтор обработки MUST быть безопасным.

#### Scenario: Согласованный change поставлен в очередь
- **WHEN** proposal MR точной согласованной версии слит
- **THEN** scope и task DAG адоптируются один раз
- **AND** claimable становятся только задачи без незавершённых зависимостей

#### Scenario: Событие постановки доставлено повторно
- **WHEN** coordinator повторно получает событие той же версии change
- **THEN** возвращается существующий execution plan
- **AND** tasks, runs и repository changes не дублируются

#### Scenario: Proposal MR слит, но сообщение о merge потеряно
- **WHEN** reconciliation обнаруживает слитый MR точной согласованной версии
- **THEN** создаётся либо возвращается тот же execution plan и его task DAG
- **AND** пригодная coding task доходит до managed dispatcher без ручного шага
- **AND** в trace видны session, версии, plan, task и последующий Agent Run

#### Scenario: Слит другой commit или approval устарел
- **WHEN** SHA слитой постановки не совпадает с одобренной версией
- **THEN** план и coding Job не запускаются
- **AND** lifecycle показывает конкретный version blocker

### Requirement: Managed worker выполняет реальный инженерный цикл
<!-- id: REQ-AIP-003 -->
Coding-попытка MUST запускать реальный LLM harness в изолированном managed Job с
immutable Context Pack, policy-derived grant и ephemeral checkout. Успешная
попытка MUST предъявить traceable commit/MR с проверками либо доказанный no-op с
причиной. Terminal callback без model/tool execution и полезного артефакта MUST
NOT считаться выполнением задачи.

#### Scenario: Агент реализует задачу
- **WHEN** coding Job получает claimable task
- **THEN** наблюдаемы model/tool events, чтение контекста, изменение checkout и запуск объявленных проверок
- **AND** commit и MR связаны с task, Agent Run и точной постановкой

#### Scenario: Worker только сообщил completion
- **WHEN** Job не запускал harness либо не предъявил artifact/no-op evidence
- **THEN** задача остаётся невыполненной
- **AND** lifecycle показывает конкретную причину неполного результата

### Requirement: Выполнение продолжается по durable state, а не по таймауту ожидания
<!-- id: REQ-AIP-004 -->
Coordinator MUST определять продолжение, retry и завершение по durable состоянию
задач, попыток, checkpoints и внешних операций. Ожидание человека или внешней
системы MUST освобождать Job. Фиксированный клиентский timeout MUST NOT
переводить весь change в failed или success; deadline MAY завершить отдельную
попытку согласно policy.

#### Scenario: Проверка длится дольше клиентского ожидания
- **WHEN** внешний build/deploy остаётся running после завершения HTTP polling window
- **THEN** change остаётся в `WAITING_EXTERNAL` с ссылкой на операцию
- **AND** событие или reconciliation продолжает его без ручного переноса контекста

#### Scenario: Pod coding agent уничтожен
- **WHEN** попытка имеет подтверждённый checkpoint, но Job исчез без terminal report
- **THEN** новая attempt получает новый grant и продолжает применимую работу
- **AND** прежний writer не может записывать и второй MR не создаётся

### Requirement: Противоречие постановки создаёт согласуемое обновление
<!-- id: REQ-AIP-005 -->
Если агент обнаруживает нехватку или противоречие согласованной постановки, он
MUST заблокировать затронутые задачи, сохранить checkpoint и создать
структурированный clarification/update proposal в исходной session. Агент MUST
NOT молча менять согласованный intent. Продолжение MUST использовать явно
согласованную новую пару версий и повторно оценить применимость незавершённых
задач.

#### Scenario: Требования противоречат друг другу
- **WHEN** coding или verification agent не может выбрать корректное поведение без изменения постановки
- **THEN** change показывает конкретный вопрос и proposed diff
- **AND** вычислительная среда освобождена до решения человека

#### Scenario: Обновление принято
- **WHEN** человек согласует новую версию intent/spec
- **THEN** impact незавершённого DAG пересчитан до возобновления
- **AND** активная попытка не переключается на новую версию молча

### Requirement: Verify проверяет commit и фактически развёрнутую версию
<!-- id: REQ-AIP-006 -->
Execution plan MUST запускать объявленные репозиторием build/test/lint задачи по
точному commit и затем минимальный Dev deployment/verification по архитектурному
binding. Проверки MUST относиться к actual deployed versions. Failure MUST
создавать дедуплицированную rework task с ограниченным evidence, а не слепой
retry или ручной перенос лога.

#### Scenario: Build прошёл, но Dev развернул другой SHA
- **WHEN** desired и actual versions различаются
- **THEN** verification не считается успешной
- **AND** blocker называет компонент и обе версии

#### Scenario: Тест или deployment упал
- **WHEN** required verification возвращает failure
- **THEN** авторизованный агент получает follow-up task и evidence
- **AND** исправленная попытка создаёт новую проверку для нового SHA

### Requirement: Человек принимает полный результат, а не terminal run
<!-- id: REQ-AIP-007 -->
Агент MAY предъявить MR и обработать замечания, но MUST NOT принимать свою
постановку, разрешать собственное blocking-замечание или выполнять merge.
Change MUST быть готов к человеческому acceptance только когда весь scope слит,
required checks и Dev verification успешны для применимых версий, blocking
review items разрешены и intent coverage не содержит необъяснённых пробелов.
После acceptance платформа MUST идемпотентно выполнить `sync/archive` и сохранить
историческую трассировку. `sync` MUST вливать дельты change в
`openspec/specs/<capability>/spec.md` тем же commit, что переносит change в
архив, по правилам OpenSpec (ADDED, MODIFIED, REMOVED; идентичность — стабильный
id требования, затем имя). Дельта, которая не применяется, MUST блокировать
archive целиком и называть требование; перенос каталога без sync MUST NOT
происходить.

#### Scenario: Одна часть результата не принята
- **WHEN** хотя бы один repository MR открыт, required check failed либо blocking review item не разрешён
- **THEN** acceptance, merge набора и archive заблокированы общей причиной

#### Scenario: Человек принял полный результат
- **WHEN** все объективные gate выполнены и уполномоченный человек принимает точную версию
- **THEN** OpenSpec sync/archive выполняется один раз
- **AND** ссылки на intent, runs, MR, checks и evidence остаются разрешимыми после archive

#### Scenario: Принятые требования попадают в спецификацию
- **WHEN** принятый change добавляет требования в существующую capability и вводит новую
- **THEN** commit архивирования содержит их в `openspec/specs/` дословно, а остальной текст спек не изменён
- **AND** повторный acceptance не дублирует ни архив, ни требования

#### Scenario: Дельта противоречит текущей спецификации
- **WHEN** дельта изменяет или удаляет требование, которого нет, либо добавляет уже существующее
- **THEN** archive не выполняется, ветка не меняется, а ответ называет требование

### Requirement: Прогресс и стоимость change видны как одна проекция
<!-- id: REQ-AIP-008 -->
REST, MCP и UI MUST давать согласованную проекцию полного lifecycle: текущий
этап, конкретные blockers, task DAG, attempts/checkpoints, MR/checks, deployment
sessions, review items, acceptance и archive. Usage и reported cost всех
связанных attempts MUST агрегироваться по change; отсутствующие значения MUST
оставаться unknown, а не превращаться в ноль.

#### Scenario: Change ждёт человека
- **WHEN** работа остановлена на clarification, risk approval, review либо acceptance
- **THEN** одна проекция называет тип ожидания, blocking object и допустимое следующее действие
- **AND** для понимания статуса не требуется сопоставлять объекты по текстовым названиям

#### Scenario: Одна задача имела несколько попыток
- **WHEN** coding run был восстановлен после потери Pod
- **THEN** change показывает обе attempts и их причинную связь
- **AND** суммарный usage не теряет первую попытку и не выдумывает отсутствующую стоимость

### Requirement: MVP подтверждается полным холодным прогоном
<!-- id: REQ-AIP-009 -->
MVP MUST считаться достигнутым только после dogfood-прогона нового намерения от
explore-чата до archive с внутренним OpenAI-compatible model endpoint, реальным
managed coding Job, repository checks, Dev verification, review/rework и human
acceptance. Приёмочный тест MUST наблюдаться красным при отключении ключевого
механизма и MUST исполнять реальные артефакты, а не их копии. Прогон MUST сохранять
устойчивые ID, точные SHA и ссылки на evidence для каждого перехода; отсутствие
любого обязательного звена MUST давать явный отказ, а не обобщённый `completed`.

#### Scenario: Транспорт работает, а coding harness отключён
- **WHEN** controller создаёт Job и получает terminal callback без запуска harness
- **THEN** end-to-end acceptance падает до создания полезного MR
- **AND** MVP не объявляется готовым

#### Scenario: Полный прогон завершён
- **WHEN** человек начинает с новой explore session и не запускает агента или перенос контекста вручную
- **THEN** сохраняется связная цепочка session → explore request/task/run → ответ →
  `agent-authored` proposal/MR → одобрение точных intent/spec SHA → execution plan →
  coding task/run/Job с Context Pack → полезный diff/MR → checks → Dev actual versions →
  review/rework → human acceptance → archive
- **AND** на этом пути один versioned clarification блокирует старую постановку до нового
  одобрения, а одно blocking review item блокирует приёмку до независимого resolve
- **AND** повтор событий и один kill/restart не создают дубликатов

#### Scenario: Отдельные API работают, но сквозной переход разорван
- **WHEN** session и обычное message существуют, а связанного explore request нет,
  либо принятый proposal требует ручного adoption или запуска Job
- **THEN** dogfood остаётся красным и называет конкретный разорванный переход
- **AND** наличие несвязанного Agent Run или отдельно успешного Job не считается evidence

#### Scenario: Несовместимый model endpoint не подменяется успешным ответом
- **WHEN** внутренний endpoint не выполняет обязательный streaming/tool-call contract
- **THEN** приёмка остаётся красной с причиной несовместимости и без публичного fallback

#### Scenario: Повторное событие не создаёт второй план
- **WHEN** событие merge одобренного proposal MR доставлено повторно
- **THEN** остаются один execution plan, один набор адоптированных задач и один dispatch

#### Scenario: Dev проверил не тот SHA
- **WHEN** repository checks зелёные, но фактически развёрнутый SHA отличается от принятого
- **THEN** приёмка остаётся красной, даже если Dev-тест завершился успешно

#### Scenario: Blocking review item ещё открыт
- **WHEN** все проверки зелёные, но blocking review item не разрешён независимо
- **THEN** человеческая приёмка и archive заблокированы

### Requirement: Чат является долговечным протоколом человека и агента
<!-- id: REQ-AIP-010 -->
Платформа MUST предоставлять двустороннюю conversation session для explore,
корректировки proposal, clarification, risk approval и acceptance. Каждое
зафиксированное сообщение MUST иметь устойчивый идентификатор, автора, порядок и
ссылки на связанные run, артефакты и provenance; потоковая доставка MAY быть
временной, но история MUST восстанавливаться после reconnect или restart.
Approval MUST быть отдельным типизированным действием с проверкой субъекта и
точной версии, а не выводиться из свободного текста. Чат MUST NOT хранить
секреты, выдавать полномочия из текста или удерживать worker во время ожидания
человека.

#### Scenario: Пользователь вернулся в разговор после перезапуска
- **WHEN** browser либо server перезапущен во время explore или clarification
- **THEN** UI восстанавливает подтверждённую упорядоченную историю и текущий blocking request
- **AND** повтор последнего client request не создаёт второе сообщение или второй run

#### Scenario: Пользователь написал согласие обычным сообщением
- **WHEN** человек пишет «одобряю», но не выполняет типизированное approval для точной версии
- **THEN** постановка, риск или acceptance остаётся несогласованным
- **AND** сообщение сохраняется как контекст без расширения полномочий

### Requirement: Внутренний пул использует OpenAI-compatible model deployments
<!-- id: REQ-AIP-011 -->
Платформа MUST представлять внутренний пул каталогом версионируемых agent
profiles с ролями, capabilities, policy, budget и concurrency, а не набором
постоянно живущих Pod или model sessions. Dispatcher MUST выбирать пригодный
профиль, а managed controller MUST создавать эфемерную attempt/Job. Первый
production harness MUST быть платформенным agent loop с OpenAI-compatible model
transport и MUST поддерживать разрешённые внутренние endpoints без зависимости
от публичного OpenAI account. `base_url`, `model_id`, compatibility profile,
private CA и ссылка на credential MUST приходить из версии profile/model
deployment и MUST NOT приниматься из prompt или task text.

Минимальный compatibility profile MUST проверять streaming Chat Completions,
коррелированные tool calls, отмену запроса и нормализованные ошибки; usage MUST
сохраняться, когда endpoint его сообщает, и MUST оставаться unknown иначе.
Readiness MUST проверять обязательные возможности безопасным probe. Платформа
MUST NOT молча переключаться на публичную либо несовместимую модель.

#### Scenario: Внутренняя модель выполнила инженерную задачу
- **WHEN** разрешённый профиль с внутренним OpenAI-compatible endpoint выбран для claimable task
- **THEN** эфемерный Job вызывает точную версию model deployment и выполняет tool calls через разрешённый MCP/sandbox
- **AND** run фиксирует profile, model, endpoint identity без credential, adapter versions, usage и созданные артефакты

#### Scenario: Endpoint совместим только по имени API
- **WHEN** readiness не подтверждает обязательный streaming, tool-call либо cancel contract
- **THEN** профиль не получает задачу, а lifecycle показывает конкретную несовместимую возможность
- **AND** публичная модель или другой профиль не выбирается вопреки сохранённой dispatch policy

#### Scenario: Пул ограничивает параллельное исполнение
- **WHEN** claimable задач больше, чем разрешает concurrency профиля или model deployment
- **THEN** лишние задачи остаются в объяснимой очереди без создания лишних Job
- **AND** освобождение capacity идемпотентно запускает следующую пригодную attempt
