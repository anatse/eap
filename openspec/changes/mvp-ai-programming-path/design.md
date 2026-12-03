# Архитектура MVP-критического пути AI Programming

## 1. Что именно считается MVP

MVP — это один реальный change, проведённый человеком и платформой через весь
цикл без ручного запуска coding agent и без переноса контекста между этапами:

```text
explore conversation
  → versioned intent + proposal
  → human-approved specification MR
  → durable execution plan / task DAG
  → internal agent pool → real platform harness in managed Kubernetes Job
  → repository checks
  → Dev deploy + verification against actual versions
  → review / fix / clarification loops
  → human acceptance and merge
  → OpenSpec sync + archive
```

Первый change должен внести небольшое, но пользовательски наблюдаемое изменение
в этот репозиторий, добавить или изменить автоматическую проверку и пройти
реальный Dev-контур. Простое создание Job, callback `completed`, вручную
запущенный Codex вне Job или MR без связи с согласованным intent не являются MVP.

## 2. Проверенное состояние системы на 2026-09-21

| Часть сценария | Что уже есть | Состояние для MVP | Пробел |
|---|---|---|---|
| Git, MR, checks, Merge Gate | реальные Git transport, MR, check runs и человеческий merge | пригодно | нет владельца полного change lifecycle |
| OpenSpec и трассировка | System/change/requirements/tasks, Context Pack, workspace/change set, обязательный trace записи | пригодно | исходный intent ещё не импортируется и не согласуется |
| Workbench | форма создаёт/обновляет обычную задачу с markdown-описанием | только UI-прототип | нет durable conversation protocol, источников контекста, intent version и proposal generation |
| Очередь и граф задач | зависимости, claim, события, review follow-up реализованы | пригодно после принятия change | нет триггера «согласованная постановка → исполнение всего графа» |
| Managed execution | отдельный controller, durable intent, K8s Job, recovery и observability реализованы и прошли dogfood | транспорт готов | текущий worker только сообщает completion и не программирует |
| Профили и доступ | дизайн и требования `REQ-APA-*` | не реализовано | нет управляемого каталога, run grant и выдачи model credentials |
| Model transport | Agent Run хранит свободные provider/model поля, но вызова модели в managed worker нет | отсутствует | нет OpenAI-compatible client, capability/readiness probe, private endpoint/CA и secret binding |
| Continuity | checkpoint, handoff, waiting, budget и external operation recovery реализованы | пригодно | не доказано на реальном coding harness внутри managed Job |
| Репозиторные проверки | legacy verification существует; `repository-native-build-tasks` спроектирован | частично | нет принятого task graph/toolchain contract для worker |
| Dev verification | binding, lease, Jenkins, actual versions, evidence и observability реализованы | пригодно | не включено в единый автономный rework loop |
| Review loop | задачи замечаний, attribution и gate реализованы | пригодно после принятия change | coordinator не возвращает замечание нужному исполнителю как часть change |
| Usage | usage/cost сохраняются на Agent Run | частично | нет агрегата по change и нет бюджета, видимого на одном экране |
| Sync/archive | OpenSpec CLI и lifecycle проекция существуют | вручную | нет финального gate и автоматизированного перехода после acceptance |

Главный архитектурный вывод: control plane почти собран, но data plane
программирования отсутствует. Дальнейшее наращивание scheduler/retry без
реального harness не приближает продуктовый MVP.

## 3. Доменная модель и источник истины

MVP не вводит вторую очередь и не делает чат источником истины. Один lifecycle
связывает существующие объекты:

- **Proposal session** — долговечная история explore/propose до согласования;
  содержит упорядоченные сообщения человека/агента, tool/provenance events,
  запросы approval/clarification и ссылки на разрешённые источники, но не
  полномочия.
- **Intent version** — `openspec/changes/<slug>/intent.md` с устойчивыми goal ID
  по `intent-traceability`; согласование относится к точной паре SHA intent и
  постановки.
- **System change** — OpenSpec change и его scope; после human approval это
  неизменяемое основание одного execution plan.
- **Repository change + Agent Task DAG** — существующая исполнимая
  декомпозиция по репозиториям. Зависимости определяют claimability.
- **Agent Run / Attempt** — одна попытка одной задачи; профиль, grant, Context
  Pack, image/adapter versions, usage и outcome закреплены за попыткой.
- **Agent profile / Model deployment** — логический участник внутреннего пула и
  неизменяемая версия его возможностей. Model deployment хранит разрешённый
  OpenAI-compatible `base_url`, `model_id`, compatibility profile и ссылку на
  credential/CA; текст задачи не может подменить эти поля.
- **Artifact** — commit, MR, checkpoint, check, deployment session, evidence
  или versioned clarification. Success без артефакта допускается только как
  явно проверенный no-op с причиной.
- **Acceptance** — человеческое решение по точной версии результата. Только
  оно вместе с объективными gate позволяет `sync/archive`.

Postgres и Git-проекция платформы остаются источником durable state. Kafka и
webhooks будят coordinator, но потеря или повтор события не меняют смысл:
reconciliation восстанавливает состояние из durable объектов.

## 4. Состояния полного change

Это агрегированная проекция, а не новая независимая машина состояний:

```text
DRAFT → EXPLORING → PROPOSED → AWAITING_SPEC_APPROVAL
      → QUEUED → EXECUTING ↔ WAITING_CLARIFICATION
                           ↔ WAITING_EXTERNAL
                           ↔ AWAITING_REVIEW
      → VERIFYING ↔ REWORK
      → AWAITING_ACCEPTANCE → COMPLETED → ARCHIVED
```

- `QUEUED` возникает только для принятой точной версии постановки.
- `WAITING_*` хранит конкретный blocking object и не удерживает worker Pod.
- `REWORK` создаёт новую задачу/попытку, сохраняя предыдущую историю.
- `COMPLETED` нельзя вывести только из `task=done`: нужны merged MR, required
  checks, Dev evidence и человеческое принятие.
- `ARCHIVED` означает выполненный `sync/archive`, а не скрытие незавершённого
  change.

Таймаут допустим только как policy deadline отдельной попытки или внешней
операции. Оркестрация MUST ожидать durable terminal/blocking state и MUST NOT
объявлять работу проваленной из-за фиксированного клиентского ожидания в 300
секунд.

## 5. Компоненты

### 5.1 Proposal workbench

Workbench ведёт сессию, показывает использованный контекст и позволяет агенту
исследовать код, архитектуру, спецификации и разрешённые MCP-источники. Кнопка
«создать постановку» создаёт/обновляет `intent.md`, proposal/design/tasks/spec
на ветке и открывает draft MR. Человек редактирует через ту же сессию и явно
согласует точные SHA; создание обычной задачи этим этапом не подменяется.

Чат использует серверный conversation protocol, а не локальное состояние UI:
каждое сообщение имеет устойчивый id, автора, sequence, timestamp и ссылки на
run/artifact/context provenance. Ответ агента передаётся потоково, но
зафиксированная последовательность восстанавливается после reconnect. В тот же
thread приходят typed requests `clarification`, `approval`, `risk_approval` и
`acceptance`; свободный текст человека не считается approval без отдельной
команды и проверки полномочий. Долгое ожидание человека завершает attempt и не
держит Pod.

Команда «спросить explorer» является отдельным действием. Уже существующий
REST-маршрут `POST /repos/{id}/conversations/{session_id}/explore` создаёт
вопрос и связанную задачу; `append_conversation_event` только пишет историю.
MCP должен предоставлять эквивалентную команду с тем же idempotency key и
проверкой владельца session. Сервер записывает вопрос, связь
`session → explore_request → agent_task` и объявление задачи как один
восстанавливаемый переход: сбой до объявления устраняется reconciliation,
повтор по `client_event_id` возвращает прежний task. Dispatcher выбирает
explore-профиль по skill tags; Agent Run наследует task id, а публикация ответа
разрешается только в session, найденную по этой связи. Это объясняет отказ
`publish_explore_result` для вручную созданного run задачи 7.1: у неё нет
`conversation_explore_request`; наличие общего `agent_task_id` недостаточно.

### 5.2 Change coordinator

Coordinator — оркестратор уровня System change. Он не исполняет модель и не
дублирует task scheduler. Его обязанности:

1. обнаружить принятую постановку;
2. сделать идемпотентный adoption scope и task DAG;
3. следить за агрегированными blockers и разблокировкой задач;
4. направлять clarification, review и verification outcomes обратно в очередь;
5. вычислять readiness к человеческому acceptance и `sync/archive`.

Managed controller остаётся оркестратором попыток: профиль → run → Job →
checkpoint/outcome. Разделение не даёт одному callback ошибочно завершить весь
change.

После человеческого согласования точной версии и слияния proposal MR
coordinator находит связь с session, проверяет commit и SHA, идемпотентно
создаёт execution plan и адоптирует DAG. Он публикует claimable coding tasks в
существующий task-status outbox; managed dispatcher резервирует intent,
выбирает профиль и создаёт Agent Run/Job. Прямой MCP-вызов «запустить Job из
session» не требуется: основанием coding-попытки служит задача принятого
плана. Событие merge только будит coordinator; периодическая сверка по
durable состоянию устраняет потерю события. Повтор не создаёт новый plan,
task или Job. Трасса хранит явные ID на каждом переходе и причину ожидания,
если диспетчер не смог выбрать профиль.

### 5.3 Внутренний пул агентов и model gateway

Внутренний пул является логическим, а не набором постоянно живущих LLM-сессий.
Каталог содержит стабильные agent principals и версии профилей ролей
`explore/spec`, `coding`, `review` и `verification`. Task объявляет требуемые
capabilities; dispatcher из `agent-profiles-and-access` выбирает пригодный
профиль по ACL, readiness, бюджету, изоляции и concurrency, а managed controller
создаёт эфемерную attempt/Job. История, ownership и checkpoint живут в
Postgres/Git, поэтому удаление Pod не удаляет «агента» и не требует держать
модельную сессию открытой.

Один платформенный agent loop обслуживает эти роли через собственный
`AgentHarnessAdapter`. Внутри него `OpenAiCompatibleModelAdapter` вызывает
разрешённый model deployment. MVP фиксирует минимальный compatibility profile:
HTTPS OpenAI Chat Completions, streaming, tool calls с корреляцией id, usage
если endpoint его возвращает, отмена HTTP-запроса и нормализованные ошибки.
Readiness MUST выполнить безопасный capability probe и не может выводиться из
одного `GET /models`. Endpoint может быть полностью внутренним; private CA и
credential разрешаются из SecretStore на run, сетевой egress ограничивается
allowlist профиля. Несколько моделей/endpoints за этим transport допустимы и не
являются несколькими harness adapters.

Если deployment не поддерживает обязательный tool calling либо context limit
задачи, dispatcher оставляет task в объяснимом ожидании или выбирает другой
совместимый профиль. Harness не эмулирует молча несовместимую семантику и не
переключается на публичную модель как fallback.

### 5.4 Реальный coding worker

Первый worker image содержит один закреплённый HarnessAdapter и coding CLI,
MCP bridge, `git`, project toolchain и только выданные run credentials. При
старте он:

1. получает immutable Context Pack и проверяет SHA/доступ;
2. создаёт ephemeral checkout/workspace;
3. исполняет задачу через LLM и MCP, а shell/fs — внутри sandbox policy;
4. запускает объявленные репозиторием проверки;
5. публикует checkpoint при waiting, либо commit/MR и terminal report;
6. передаёт usage; секреты и локальный диалог не попадают в checkpoint.

`report-completion.sh` остаётся только continuity fixture и не может быть
профилем `coding`.

### 5.5 Verification и rework

Проверка состоит из двух уровней:

- repository checks исполняют `.platform/tasks.yaml`/совместимый legacy
  adapter по точному commit;
- Dev verification использует architecture binding, lease, внешний Jenkins,
  actual deployed versions, тесты, логи и метрики.

Failure создаёт структурированный follow-up с evidence и новой попыткой;
coordinator не повторяет вслепую внешнюю операцию. Успех на другом SHA не
разблокирует текущий result.

### 5.6 Human gates

Человек обязателен в трёх местах: согласование постановки, действия высокого
риска и принятие результата/merge. Агент может открыть MR и объявить его
готовым, но не может принять собственную постановку, resolve собственного
blocking review item или merge.

## 6. Интеграция существующих capability

| Интеграционная обязанность | Существующий контракт | Что добавляет `REQ-AIP-*` |
|---|---|---|
| intent/version/goal | `REQ-INT-001…006` | связывает explore session, proposal approval и execution plan |
| task DAG и feedback | `REQ-AEP-004…009` | запускает и завершает граф в рамках одного change |
| профиль/grant/secrets и внутренний пул | `REQ-APA-001…008` | связывает логического агента, OpenAI-compatible model deployment и настоящую attempt |
| Job/retry/waiting | `REQ-MAE-001…009`, `REQ-AWC-001…010` | запрещает считать transport callback результатом программирования |
| multi-repo artifacts | `REQ-AGENT-SDD-018…023,027,035…038` | задаёт единый execution plan и acceptance всего scope |
| checks | `REQ-RBT-001…006` | включает task graph в autonomous verify/rework loop |
| Dev | `REQ-ADV-001…008` | делает deployment обязательным MVP gate, а не отдельной демонстрацией |
| review | `REQ-CR-007…013` | возвращает замечания в тот же change lifecycle |
| usage | `REQ-AOBS-003`, `REQ-AWC-008` | агрегирует попытки по change и показывает unknown честно |

## 7. Архитектурные развилки для ратификации

До реализации задачи 2.1 должны быть явно приняты следующие решения.

### AIP1 — хранилище workbench session

**Ратифицировано: B.**

- **A:** переиспользовать `agent_task.description`. Дешевле, но смешивает
  несогласованное обсуждение с исполнимой задачей и не даёт версий/источников.
- **B:** отдельная durable proposal session в Postgres, а при
  propose — Git-артефакт `intent.md`. Это сохраняет границу «обсуждение ≠
  принятая постановка» и соответствует I1-B.

### AIP2 — размещение change coordinator

**Ратифицировано: B.**

- **A:** background loop в `apps/server`. Меньше deployment units, но
  lifecycle/retries снова конкурируют с API.
- **B:** отдельный модуль/state machine в deployment
  `agent-controller`, использующий публичные API и durable state платформы.
  Это продолжает ратифицированное M1-B и не создаёт новый привилегированный путь.

### AIP3 — первый production harness (ратифицировано 2026-09-21)

Принято: платформенный agent loop за собственным `HarnessAdapter` и отдельный
OpenAI-compatible model transport. Model endpoint, `model_id`, compatibility
profile, private CA и ссылка на credential версионируются в agent profile/model
deployment. Первый MVP MUST работать с внутренним endpoint и не зависеть от
учётной записи OpenAI или от Codex CLI.

Process adapters к Codex/Claude и альтернативная реализация loop на внешней
библиотеке остаются будущими реализациями того же HarnessAdapter contract. Это
решение сохраняет vendor-neutral task/run/checkpoint state, но не сводит
совместимость к строке `base_url`: обязательные streaming/tool-call/cancel
возможности проверяются contract suite и readiness probe.

### AIP4 — топология результата

**Ратифицировано: B.**

- **A:** один общий MR независимо от числа репозиториев — невозможно без
  смешения Git histories.
- **B:** один repository change/MR на репозиторий и
  существующий change set как агрегат. Частичный результат остаётся видимым.

### AIP5 — минимальный verification gate

**Ратифицировано: B.**

- **A:** только repository checks. Быстрее, но не доказывает сценарий со
  стендом и внешними интеграциями.
- **B:** repository checks плюс один реальный shared Dev
  deployment/test cycle. IFT/НТ остаются следующим этапом.

## 8. Доказательство MVP

Финальный сценарий запускается на свежем намерении и создаёт реальные записи,
Job, commit, MR, checks, Dev session, review item, acceptance и archive. В нём
обязательно наблюдаются красные прогоны минимум для четырёх защит:

1. отключённый запуск harness не позволяет callback объявить success;
2. повтор события не создаёт второй execution plan/Job/MR;
3. check или actual deployed SHA не совпадает — acceptance заблокирован;
4. неразрешённое blocking-замечание или несогласованный update intent блокирует
   merge/archive.

Доказательства прикладываются к change по стабильным идентификаторам. Скриншот,
локальный shell history или зелёный unit test отдельного scheduler не заменяют
сквозной прогон.

## 9. За границей MVP

IFT и НТ, нагрузочные испытания, автоматический merge, multi-region,
автоматическое принятие изменений intent, несколько одновременно поддерживаемых
реализаций agent loop/HarnessAdapter, marketplace skills и оптимизация
стоимости. Несколько разрешённых внутренних моделей и endpoints за одним
OpenAI-compatible transport входят в архитектуру MVP. Остальные исключения не
нужны для доказательства первого полного AI Programming lifecycle.
