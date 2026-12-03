# Рабочее пространство продуктового AI-процесса

## Why

На master платформы `bdef6882f6cf7637d35bdac8d0354aa14f593fa7` уже есть
составные части, но нет общего представления управляемого процесса:

- `web/src/pages/RepoChangeViewPage.tsx:79` показывает приёмку;
  `:94` — список задач под названием «Задачи и DAG», `:95` — runs,
  `:96` — MR, checks и Dev evidence. Эти карточки не показывают переходы
  между этапами Discovery и Delivery и не управляют запуском процесса.
- `web/src/pages/RepoTasksPage.tsx:439` содержит `AttemptsBadge`: журнал
  попыток и событий. `openspec/changes/agent-coding-iteration/tasks.md:286`
  оставляет 5.1 открытой; `:307` прямо называет недоказанные свойства.
- `crates/metadata/src/model_catalog.rs:168` описывает coding
  `process-definition` как список стадий, а не продуктовый lifecycle.
  `openspec/changes/agent-coding-iteration/design.md:217` закрепляет эту область.
- `openspec/changes/mvp-ai-programming-path/specs/ai-programming-lifecycle/spec.md:191`
  уже требует общей проекции lifecycle. Новый change развивает эту интеграцию.

Пользователь уточнил целевую модель AI PDLC: Discovery обосновывает, что строить,
Delivery строит и проверяет продукт, человек направляет работу и принимает
результаты. В AWS AI-DLC также выделены Inception, Construction и Operations;
этапы адаптируются к задаче, а решения сохраняют человеческие контрольные точки.
Источники: [методология AWS](https://aws.amazon.com/blogs/devops/ai-driven-development-life-cycle/),
[адаптивные workflows AWS](https://aws.amazon.com/blogs/devops/open-sourcing-adaptive-workflows-for-ai-driven-development-life-cycle-ai-dlc/).
Это ориентиры модели, а не заявление о сертификации или полной реализации AWS AI-DLC.

Дополнительное основание 2026-10-06 на master платформы
`e9e5f0aff82ef20193356e0393e4eca557daf4fd`:
`crates/spec/src/store.rs:621` сохраняет старт execution без dispatch стадии;
`crates/spec/src/product_process.rs` (ProductProcessStage) не содержит hooks
или профиля агента; `apps/agent-controller/src/lib.rs:3385` связывает запуск
managed worker с task event; `apps/agent-controller/src/worker.rs:2972`
пропускает стадии без runnable skill. Jenkins реализован как DeploymentAdapter
в `apps/server/src/jenkins_adapter.rs:89`, а не как запуск агента контроллером.
Живой execution `bcf92b96-6655-4fbd-8590-af596df864e7` остаётся на problem,
без approved plan, Dev verification, review и acceptance. Ручные результаты,
зелёные MR и build identity не доказывают исполнение всего процесса.
Пользователь уточнил: процесс исполняется агентами контроллера, скилы можно
привязать до/после каждой стадии, способы запуска сменны. Новая capability
или отдельный change для этого уточнения не создаются.

Дополнительное основание управления 2026-10-06 на master платформы
`aaae09165d8923db90033b1db2ceaa68fddca0a9`:
`web/src/pages/RepoChangeViewPage.tsx:91` уже содержит Start процесса,
но `web/src/api.ts:2990` передаёт только process slug и ключ идемпотентности;
`apps/server/src/spec_api.rs:774` не принимает выбранный этап, сессию или
версии входов. `crates/spec/src/store.rs:673` выбирает только entry_stage.
`web/src/pages/RepoProductProcessesPage.tsx:34` показывает определения, без
команд отдельных этапов. Git import сохраняет source SHA документов
(`apps/server/src/spec_import.rs:846` проверяет это на настоящем Git-дереве),
а сессия создаётся независимо (`crates/metadata/src/conversation.rs:594`).
Следовательно, загрузка спецификации через Git сама не образует связь с
диалогом или новым execution. Пользователь потребовал интерфейсный запуск
из существующих Git-спецификаций и возможность начать или повторить любой этап.

Дополнение 2026-10-09 предлагается для merge/adoption до реализации.
На master `2dbb440b614f72b01b4c94d1d803d4efd225739a`:
`apps/agent-controller/src/worker_propose.rs:220` уже передаёт временный отказ
в существующую retry-цепочку, а `crates/agentgw/src/lib.rs:12380` сохраняет
proposal-задачу. Но `apps/server/src/managed_job_intents.rs:1054` ограничивает
ожидание временем, не числом обращений; `crates/metadata/src/model_catalog.rs:401`
и `crates/agent-controller/src/lib.rs:308` не содержат отдельного provider-лимита.
Без известного reset `apps/server/src/managed_job_intents.rs:1131` не ставит
общую паузу; `apps/server/src/agent_runs.rs:1176` допускает model requests по
существующему бюджетному механизму, без circuit breaker.
Реальный follow-up Run `30af0c36-3bf2-476d-bf26-1a1e8df81dd3` получил
connection timeout на втором запросе и был отменён старым кодом.
Пользователь поручил число попыток и breaker; новый change не создаётся.

## What changes

1. Новая интеграционная capability `ai-product-lifecycle-workbench`, REQ-PLW-001…008:
   версия определения, запуск, граф этапов, результаты, связи и история решений.
2. Первая версия: читаемая схема определения и исполнения Discovery/Delivery,
   раскрытие coding-попыток, blockers, checks, MR и Dev evidence; доступные
   человеку команды запуска, паузы, продолжения и отмены.
3. Согласование, уточнение, review и приёмка открывают существующий объект;
   схема отражает его реальное состояние и обновляется после решения.
4. Контракт включает этапы, типизированные переходы, ссылки на роли и условия
   согласования. Публикация через Git фиксирует неизменяемую версию. Неизвестные
   исполнители и условия отклоняются, определение не создаёт новых полномочий.
5. Результаты Discovery связаны с версией intent/spec Delivery; возврат имеет
   причину и отдельное посещение этапа. Выполненная ранее работа сохраняется.
6. Дополнение 2026-10-06, REQ-PLW-009…013: готовые стадии исполняет controller;
   каждая стадия допускает before/after skills и назначение агента; единый
   адаптер запуска поддерживает Kubernetes Job, Jenkins и внешнюю
   многоагентскую систему с проверенным результатом и восстановлением.
7. Дополнение управления 2026-10-06, REQ-PLW-014…015: интерфейсный запуск из
   Git-спецификаций или диалога, автоматическое создание/использование сессии
   и внутренний `session_id` в Start; выбор любого этапа Discovery/Delivery,
   повтор с новым посещением и выбором версий входов. Права, gates и обязательные
   входы проверяются сервером, история и прежние результаты сохраняются.
8. Проект дополнения 2026-10-09, REQ-PLW-016…018: отдельный provider-лимит
   закреплённого профиля, circuit breaker конкретной версии deployment модели
   и автоматическое продолжение активной цепочки после временного отказа.
   Старые профили без поля сохраняют принятую временную границу; существующие
   cancel/pause/gates и immutable pins обязательны.
9. Вторая версия: визуальное редактирование того же контракта, предварительная
   проверка и публикация для новых запусков. Не входит в готовность первой версии.

## Impact

Дополнение provider recovery опирается на принятую capability
`agent-coding-iteration` (REQ-ACI-025…030 из заархивированного
`model-limit-continuation`) и merged proposal retry
`c3833e09388a73fe7e0ae645f74f5aa9df05a3ca`.
Затрагивает существующие profile/catalog validation, controller selection pins,
managed retry reservation, model admission/usage, `model_deployment_pause`,
проекцию ожидания и формы каталога `web/src/pages/OrgModelsPage.tsx`.
Дополнение не переоткрывает архивный change и не вводит параллельный scheduler,
retry manager или каталог. Задачи 4.46–4.49 ниже самостоятельны и не заменяют 5.1.

- Новая capability связывает существующие `ai-programming-lifecycle`,
  `agent-coding-iteration`, `agent-native-sdd`, `agent-work-continuity`,
  `managed-agent-execution`, `agent-task-orchestration` и наблюдаемость.
- Код будущей реализации: `crates/spec` (контракт определения и импорт),
  `crates/metadata` (durable execution/control), `apps/server` (проекция и команды),
  `crates/agentgw` (MCP-паритет), `apps/agent-controller` (границы диспетча),
  `web` (просмотрщик на странице change и раскрытие цепочки).
- Документы: существующий change дополняется intent/proposal/design/spec/tasks;
  новая capability или отдельный change для уточнения не создаются. Существующая постановка ACI
  и статусы её задач не переписываются.
- Зависимости по поведению: согласованный intent/proposal, durable task/run связи,
  coding stages/events, checkpoints, checks/Dev evidence и приёмка. Открытые
  задачи `mvp-ai-programming-path` и ACI остаются самостоятельными; отсутствие
  их доказательств отображается честно, а не компенсируется новым статусом UI.
- Граница V1: один репозиторий, один change на запуск; граф отражает существующие
  исполнители; существующий controller получает scheduling стадий, hooks и
  адаптеры запуска по design D8–D12, интерфейсные входы и ручные команды по D13–D14.
  Вход с выбранного этапа и повтор относятся к управлению V1, а не к редактору V2.
  Решения D13.1–D14.2 явно приняты пользователем 2026-10-06:
  Git-вход без обязательного intent, отдельная рабочая сессия, один текущий
  путь и показ вычисленных зависимостей перед повтором. Реализация следует им.
  Нет нового универсального workflow engine, автослияния,
  автоматического изменения принятой спецификации, новых внешних источников
  customer feedback или production-оператора эксплуатации.
