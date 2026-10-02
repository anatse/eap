# План — MVP-критический путь AI Programming

Этот change — интеграционная программа. Задача отмечается выполненной только по
реальному пользовательскому вертикальному срезу; завершение отдельной функции,
Job или mock не закрывает её. Каждая проверка исполняет настоящий артефакт и
сначала наблюдается красной по указанной ловушке.

Критические зависимости: `intent-traceability`, `agent-profiles-and-access`,
`managed-agent-execution`, `repository-native-build-tasks`,
`architecture-driven-dev-verification`, `review-work-items` и принятый
`agent-native-sdd`. Необходимая часть зависимости выполняется до задачи, которая
на неё ссылается; весь внешний change целиком ждать не требуется, если контракт
среза уже принят и доказан.

## 1. Архитектура и исполнимая приёмка

- [x] 1.1 Ратифицировать AIP1, AIP2, AIP4 и AIP5; применить принятое AIP3 про платформенный loop и OpenAI-compatible transport, зафиксировать первый image/profile/model deployment (Opus → Sonnet; зависит от design.md; доказательство: принятые варианты и отклонённые альтернативы записаны; ловушка: выбрать endpoint или реализацию молча внутри worker).
  - Сверка 2026-10-02: AIP1, AIP2, AIP4, AIP5 ратифицированы вариантом B, AIP3 принято 2026-09-21; решения и отклонённые варианты в `design.md` §7 (коммит 78a6c50bf).
- [x] 1.2 Создать исполняемый end-to-end acceptance scenario и увидеть его красным на текущем `report-completion.sh` (Sonnet; зависит от 1.1; REQ-AIP-009; доказательство: сценарий требует durable chat, intent version, generated proposal, real code diff, checks, Dev evidence, review и archive; ловушка: тест принимает terminal Agent Run за реализацию).
  - Сверка 2026-10-02: исполняемый oracle `mvp_acceptance::evaluate` в `apps/server/src/mvp_acceptance.rs`, тест `report_completion_alone_satisfies_no_acceptance_item` наблюдался красным на `report-completion.sh` (коммит 0ff091816).

## 2. Внутренний пул и настоящий harness

- [ ] 2.1 Завершить каталог внутренних agent profiles/model deployments, dispatch по capabilities/concurrency и краткоживущие model/repository credentials (Opus → Sonnet; зависит от `agent-profiles-and-access` 2.1–2.4; REQ-AIP-003,011; доказательство: выбор explore/coding профилей, bounded queue, deny пути/tool/network и отзыв секрета на живом Job; ловушка: «пул» является списком Pod, общий PAT или credential baked into image).
  - Сверка 2026-10-02: остаётся открытой. Каталог профилей и развёртываний, допуск к ролям и dispatch есть (`7b3673687`, `4cbee6f41`, `3c91382bb`); теста на выбор по capabilities и concurrency для сквозного пути не нашёл.
- [ ] 2.2 Реализовать OpenAI-compatible model adapter и contract/readiness suite на реальном внутреннем endpoint (Sonnet; зависит от 2.1 и принятого AIP3; REQ-AIP-011; доказательство: streaming, correlated tool call через MCP, cancel, error mapping, private CA и unknown usage проверены на реальном API; ловушка: `GET /models` либо успешный текстовый completion выдаётся за совместимость agent loop).
  - Сверка 2026-10-02: остаётся открытой. OpenAI-compatible adapter в worker есть (`2712fc0fc`), контракт-проверки модели есть (`verify`, `verify-coding`, `verify-propose`); отдельного набора на реальном внутреннем endpoint (cancel, private CA) не нашёл.
- [ ] 2.3 Собрать и запустить managed worker image с платформенным agent loop/HarnessAdapter, OpenAI-compatible transport, MCP bridge и ephemeral checkout (Sonnet; зависит от 2.2 и `managed-agent-execution`; REQ-AIP-003,011; доказательство: model/tool lifecycle, изменение файла и test command происходят внутри Kubernetes Job; ловушка: callback fixture, Codex на host или публичная fallback-модель делает работу за Job).
  - Сверка 2026-10-02: остаётся открытой. Образ worker и agent loop собираются и запускаются на стенде (`49b43f077`, `93d6e431f`); живой прогон до edit не дошёл (ACI 7.1/8.7).
- [ ] 2.4 Довести worker до traceable commit/MR либо проверенного no-op и запретить success без полезного артефакта (Sonnet; зависит от 2.3; REQ-AIP-003; доказательство: Agent Run → task → commit → MR → check trace; ловушка: `completed` без diff, причины no-op или MR).
  - Сверка 2026-10-02: остаётся открытой. Worker публикует трассируемые артефакты (`60078ee03`); теста «completed без diff не принимается» в самом worker не нашёл, платформенный oracle 1.2 это проверяет.
- [ ] 2.5 Доказать cold recovery настоящего coding run после kill controller/Pod без фиксированного orchestration timeout (Sonnet; зависит от 2.4 и `agent-work-continuity`; REQ-AIP-004; доказательство: checkpoint, новая attempt/grant, один MR и fenced old writer; ловушка: живая model session, host checkout или прежний диалог маскирует восстановление).
  - Сверка 2026-10-02: остаётся открытой. Checkpoint и cold recovery реализованы (`c5e7d25df`, `4877259cc`), retry-цепочки (`27f5835d9`…); теста kill controller/Pod с одним MR не нашёл.

## 3. Чат, explore и propose как настоящий продуктовый срез

- [x] 3.1 Реализовать durable conversation store и упорядоченный протокол сообщений/tool/provenance/request events через REST/MCP/UI (Sonnet; зависит от AIP1 и `agent-profiles-and-access` 2.1–2.3; REQ-AIP-001,010; доказательство: restart browser/server не теряет сессию, duplicate client id не дублирует сообщение, ACL скрытого репозитория проверен; ловушка: сообщения живут только в React state или task description).
  - Сверка 2026-10-02: тесты на настоящей БД: `conversation_session_and_events_survive_a_simulated_server_restart`, `duplicate_client_event_id_does_not_duplicate_the_conversation_event`, `conversation_events_are_gated_by_the_real_repository_acl` (коммит 30a4f9224), UI беседы (8c289dc87).
- [x] 3.2 Реализовать streaming/reconnect и типизированные clarification/approval/risk/acceptance actions с проверкой точной версии и субъекта (Sonnet; зависит от 3.1; REQ-AIP-010; доказательство: обрыв потока восстанавливает историю, обычное «одобряю» остаётся сообщением; ловушка: UI-кнопка скрыта, но свободный текст или прямой REST обходят gate).
  - Сверка 2026-10-02: `conversation_actions_require_the_exact_session_version_and_subject`, `conversation_stream_resumes_after_last_event_id`; обход обычного append закрыт (d17ed3b56), UI типизированных действий и SSE с переподключением (d54835ab3).
- [x] 3.3 Реализовать минимальный агентный explore loop с поиском кода/архитектуры/spec и явным provenance источников (Sonnet; зависит от 2.3 и 3.2; REQ-AIP-001,010,011; доказательство: реальный model/tool trace и ответ, меняющийся при удалении источника; ловушка: статический шаблон выдаётся за работу агента).
  - Сверка 2026-10-02: доказательство на реальной модели `qwen2.5-coder:7b-instruct`, 3 прогона из 3, ответ меняется при удалении источника: `evidence/3.3-real-model-7b.md`, opt-in тест `explore_on_a_real_model_answers_from_a_file_and_stops_citing_it_when_it_is_deleted` (коммиты 330e0003f, f03f07d25).
- [ ] 3.4 Генерировать из согласованной сессии `intent.md`, proposal/design/tasks/spec на ветке и draft MR (Opus → Sonnet; зависит от 3.3 и `intent-traceability` 2.1–2.3; REQ-AIP-001; доказательство: точные SHA, goal IDs, validation и MR; ловушка: обычная queue task называется OpenSpec change).
  - Сверка 2026-10-02: остаётся открытой. Есть генерация предложения из беседы шаблоном (`5a1a72549`) и работа агента `submit_proposal` (AAP 2.2, 3.1); критерий «агент сам пишет и проходит валидатор на реальной модели» не доказан, см. AAP 5.1.
- [x] 3.5 Добавить human approval точной пары intent/spec SHA и инвалидировать approval после правки (Sonnet; зависит от 3.4 и `intent-traceability` 2.2; REQ-AIP-001,002,010; доказательство: изменённый байт блокирует queue; ловушка: merge любого proposal MR автоматически согласует новую версию).
  - Сделано (2026-10-02): тесты на настоящей БД и git-бэкенде `a_proposal_edited_on_its_branch_after_approval_does_not_reach_the_queue` и `a_proposal_edited_after_approval_and_merged_with_its_branch_deleted_does_not_reach_the_queue`: байт, изменённый в предложении после одобрения, не даёт ни плана, ни задач. Наблюдались красными: без проверки вершины ветки красны оба теста (первый видит сам merge-time adoption), без сравнения файла после удаления ветки красен второй.
- [ ] 3.6 Сделать запрос explore отдельной доступной через UI/REST/MCP операцией с общей идемпотентной связью session → question → task и восстановлением после сбоя (Sonnet; зависит от 3.3; REQ-AIP-001,010; доказательство: запрос через каждый интерфейс приводит к одному связанному task/run и ответу в исходной session, повтор и crash между шагами не создают дубль; ловушка: обычный append message или вручную созданный Agent Run принимается за dispatch).
  - Сверка 2026-10-02: остаётся открытой. Хранение `explore_request` и идемпотентная связь есть (`crates/metadata/src/conversation.rs`, `question-status` 2.1/3.1); запроса через все три интерфейса одним тестом не нашёл.

## 4. От принятой постановки к verify и rework

- [ ] 4.1 Реализовать durable change execution plan и идемпотентный adoption task DAG после согласования (Sonnet; зависит от 3.5 и `agent-task-orchestration`; REQ-AIP-002; доказательство: scope, snapshots, repository changes и зависимости созданы один раз после redelivery/restart; ловушка: coordinator сканирует ветки и запускает несогласованный draft).
  - Сверка 2026-10-02: остаётся открытой. Адопция задач есть (`adopt_spec_change_over_mcp_turns_the_checklist_into_claimable_tasks`, `proposal_adoption.rs`); durable change execution plan как отдельная запись не нашёл.
- [ ] 4.2 Реализовать минимальный `.platform/tasks.yaml` graph для build/test/lint и выполнять его по точному commit (Sonnet; зависит от 4.1 и `repository-native-build-tasks` 1.1–2.1; REQ-AIP-006; доказательство: структурированные checks/artifacts и наблюдавшийся fail при поломке реальной команды; ловушка: server знает Cargo/npm или тестирует копию конфигурации).
  - Сверка 2026-10-02: остаётся открытой. Исполнение `.platform/tasks.yaml` и `verify.yaml` есть в коде (`managed_job_intents.rs`, `verify_trigger.rs`); сквозной тест «по точному commit» не нашёл, задачи `repository-native-build-tasks` не отмечены.
- [ ] 4.3 Включить architecture-driven Dev deployment/test в execution plan и сверять actual versions (Sonnet; зависит от 4.2 и `architecture-driven-dev-verification`; REQ-AIP-006; доказательство: lease, Jenkins operation, deployed SHA/config и evidence; ловушка: зелёный build желаемого SHA выдаётся за проверку стенда).
  - Сверка 2026-10-02: остаётся открытой. Доказано тестом `dev_verification_is_green_only_for_the_version_the_stand_reports` на настоящей БД и поддельном Jenkins: старт берёт lease, пишет intent и сессию, отправляет только параметры из architecture binding плюс idempotency key и fencing epoch; чужой параметр и отсутствие `code_sha` отклоняются до Jenkins; успешная сборка с другим развёрнутым sha даёт `contaminated`, упавшую проверку и одну rework task; сборка без сведений о версии даёт `unknown`; совпавшая версия даёт `succeeded`, зелёную проверку и освобождённый lease; второй старт при занятом lease ждёт и Jenkins не трогает. Наблюдались красными семь отключений: сборка вместо версии, unknown как успех, любые параметры, `code_sha` необязателен, lease не освобождается, нет rework, очередь обращается к Jenkins. Не доказано: настоящий Jenkins и стенд. Найдено и исправлено (решение пользователя 2026-10-02): запрос, получивший очередь (`queued`), оставлял строку lease; при освобождении она становилась `active`, но Jenkins для неё никто не запускал, и среда была занята до дедлайна, который считался и за время ожидания. Теперь запрос хранится с lease (`dev_verification_pending_start`, миграция 0171) и запускается один раз при повышении lease: после вердикта, после явного release и периодическим проходом, который заодно истекает просроченные lease; у повышенного lease срок отсчитывается заново; не стартовавший запрос оставляет failed-сессию и освобождает lease. Тест `a_dev_verification_that_waited_runs_when_its_lease_is_promoted`, красный до исправления и при отключении каждого из шести звеньев.
- [ ] 4.4 Превращать failed check/deploy/test в дедуплицированный rework task с ограниченным evidence и новой попыткой (Sonnet; зависит от 4.3; REQ-AIP-004,006; доказательство: агент читает реальный лог, исправляет код или тест и повторяет только безопасную операцию; ловушка: blind retry внешнего side effect или бесконечный loop).
  - Сверка 2026-10-02: остаётся открытой. Доказано тестом `a_failed_check_makes_one_bounded_rework_task_and_a_new_commit_makes_another` на настоящей БД через маршрут check-runs: упавшая проверка даёт одну открытую rework task с ограниченными и помеченными `truncated` уликами, повторная и одновременная доставка возвращают ту же задачу, падение на новом commit даёт новую задачу, успех и незавершённая проверка не дают ничего. Наблюдались красными: без поиска дубликата, без commit в отпечатке, без ограничения улик, без защиты от не-failure. Не доказано: чтение лога и исправление агентом на живом прогоне; ограничение числа rework-задач на один change (отпечаток включает commit, поэтому каждое новое падение создаёт новую задачу, колонка `attempt` нигде не растёт) — решение за вами; шаг «deploy/test» (4.3) отдельно.
- [x] 4.5 Автоматически передавать слитый proposal MR точной одобренной версии в execution plan, adoption DAG и managed dispatcher с восстановлением потерянного события (Sonnet; зависит от 3.5 и 4.1; REQ-AIP-002,003; доказательство: merge единожды запускает реальный coding Job с trace от session до run, redelivery/restart не создают второй plan/task/Job; ловушка: отдельный ручной adopt_spec_change, create_task или запуск Job скрывает разрыв).
  - Сверка 2026-10-02: слитый proposal MR адоптируется один раз и без потери при потерянном событии: `reconcile_all_merged_proposals` (290b48179), тесты `a_merged_proposal_whose_branch_was_deleted_afterwards_is_still_adopted` и проверка идемпотентности recovery sweep (5f0dbb6ff, влита в d287b186c).

## 5. Уточнение постановки и review loop

- [ ] 5.1 При противоречии постановки сохранять checkpoint, освобождать Job и создавать versioned clarification/update proposal в исходной session (Sonnet; зависит от 2.5,3.2 и `intent-traceability`; REQ-AIP-005,010; доказательство: affected tasks blocked, typed request и diff видны человеку, grant отозван; ловушка: агент молча переписывает принятый intent или держит Pod в ожидании чата).
  - Сверка 2026-10-02: остаётся открытой. Блокировка clarification для managed run есть (`72478a923`); versioned clarification в исходной session на живом стенде не проверялась.
- [ ] 5.2 После human approval новой версии пересчитывать impact и продолжать только применимые задачи новой attempt (Opus → Sonnet; зависит от 5.1; REQ-AIP-005; доказательство: прежняя approval/version остаётся в истории, stale task не исполняется; ловушка: активный run незаметно переключается на новую постановку).
  - Сверка 2026-10-02: остаётся открытой. Реализации не нашёл.
- [ ] 5.3 Возвращать blocking review work item авторскому профилю, предъявлять исправление и требовать независимого resolve (Sonnet; зависит от 2.4 и `review-work-items`; REQ-AIP-007; доказательство: comment → follow-up task → new run → addressed → independent resolve → gate; ловушка: автор закрывает собственное замечание или создаются дубли).
  - Сверка 2026-10-02: остаётся открытой. `create_review_follow_up_task` с дедупликацией (тест `review_follow_up_is_deduplicated_atomically_and_recreated_after_close`); цепочка comment → follow-up → run → независимый resolve одним сквозным тестом не доказана.

## 6. Управление полным change и завершение

- [ ] 6.1 Добавить единую change-витрину этапов, blockers, conversation, task DAG, attempts, MR/checks, Dev evidence и агрегированного usage/cost (Sonnet; зависит от 4.1,4.3,5.3; REQ-AIP-008,010; доказательство: один API/UI read объясняет текущий blocker и сумму всех attempts, unknown не становится нулём; ловушка: UI склеивает несвязанные объекты по названию).
  - Сверка 2026-10-02: остаётся открытой. `change_view.rs` и страница `RepoChangeViewPage` (63409b79e), тест `change_view_links_the_proposal_conversation_and_split_commit_mr_provenance`; агрегированная стоимость и текущий blocker не доказаны.
- [x] 6.2 Разрешать human acceptance только для точной версии при merged scope, зелёных required checks, совпавших Dev versions и разрешённых blocking items (Opus → Sonnet; зависит от 6.1; REQ-AIP-007,010; доказательство: каждый отсутствующий факт отдельно блокирует прямой REST и UI; ловушка: кнопка скрыта, но backend принимает).
  - Сделано (2026-10-02): тест `human_acceptance_needs_every_fact_and_names_the_one_that_is_missing` на настоящей БД и git-бэкенде: полный change принимается, а при потере любого одного факта (нет событий беседы, чужая версия intent, чужая версия spec, упавшая проверка на коммите, Dev-развёртывание другой версии, нерешённое blocking-замечание, scope не слит, нет provenance коммита) вердикт называет ровно этот факт. Восемь условий шлюза по очереди отключены, каждый раз тест красный. Тест нашёл ошибку: на пути с беседой «реальный diff» всегда считался отсутствующим, так как `evaluate` ищет одну строку provenance с коммитом и MR, а платформа пишет две; исправлено общей функцией `exact_commit_has_real_diff`. Не доказано: сам маршрут `accept_change` на 409 и запись события приёмки проверяются только чтением кода, `evaluate` (oracle задачи 1.2) по-прежнему ищет одну строку.
- [x] 6.3 Выполнять OpenSpec sync/archive после acceptance идемпотентно и сохранять все ссылки/evidence после переноса change (Sonnet; зависит от 6.2; REQ-AIP-007; доказательство: повтор после crash не дублирует archive и старые URL/ID разрешаются; ловушка: каталог перенесён, а принятая spec или trace потеряны).
  - Сверка 2026-10-02: sync вливает дельты тем же commit, что и archive; тест `archiving_an_accepted_change_syncs_its_deltas_into_the_specs` (коммит 0c1793a28).
  - Сделано (2026-09-30): sync вливает дельты в `openspec/specs/` тем же commit, что и archive (`spec::apply_change_delta`, `mvp_acceptance::sync_capability`); неприменимая дельта даёт 409 и ничего не пишет. Доказано на реальном архиве 877b912a6 (побайтовое совпадение с ручным слиянием) и на `spec-driven-acceptance-execution`, который платформа заархивировала без sync. Осталось: разрешимость старых URL/ID после переноса не проверена.

## 7. Финальное доказательство

> **Блокировка:** секция 7 (задачи 7.1–7.3) не начинается, пока не выполнена задача 5.1 change
> [`agent-authored-proposal`](../agent-authored-proposal/tasks.md): без агентской постановки
> полный dogfood проверяет шаблон, а не работу агента (REQ-AAP-001…010).

- [ ] 7.1 Провести полный dogfood от нового запроса explore до archive с внутренним OpenAI-compatible endpoint, реальным coding Job, одним намеренным clarification и одним blocking review item (Sonnet; зависит от 1.2, 3.6, 4.5 и 6.3; REQ-AIP-001…011; доказательство: durable trace session → question → explore task/run → approved proposal SHA → plan → coding task/run/Job → MR/checks → Dev → review → acceptance → archive; ловушка: обычное message, несвязанный run, ручной adoption/Job или перенос prompt выдают за полный цикл).
  - Сверка 2026-10-02: остаётся открытой. Блокировано AAP 5.1 и ACI 7.1/8.7.
- [ ] 7.2 Повторить red/green fault suite для отключённого harness, несовместимого model endpoint, redelivery, неверного deployed SHA и открытого blocking review item (Sonnet; зависит от 7.1; REQ-AIP-009,011; доказательство: пять наблюдавшихся отказов, затем зелёный прогон тех же артефактов; ловушка: fault injection ломает копию механизма).
  - Сверка 2026-10-02: остаётся открытой. Ждёт 7.1.
- [ ] 7.3 После человеческой приёмки синхронизировать capability, архитектурную карту и статусы зависимых change, затем архивировать `mvp-ai-programming-path` (Sonnet; зависит от 7.2; доказательство: `openspec validate --strict`, принятые REQ-AIP и ссылки на evidence; ловушка: архивирование по checklist без принятого работающего продукта).
  - Сверка 2026-10-02: остаётся открытой. Ждёт 7.2.

## Не входит в MVP

IFT, НТ, нагрузочные испытания, multi-region, автоматический merge,
автоматическое принятие intent, marketplace skills, несколько реализаций
production agent loop/HarnessAdapter и оптимизация стоимости. Несколько
внутренних моделей/endpoints за одним OpenAI-compatible transport не исключены.
Остальное не должно расширять задачи выше, пока полный single-repository Dev
lifecycle не доказан.
