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
6. Вторая версия: визуальное редактирование того же контракта, предварительная
   проверка и публикация для новых запусков. Не входит в готовность первой версии.

## Impact

- Новая capability связывает существующие `ai-programming-lifecycle`,
  `agent-coding-iteration`, `agent-native-sdd`, `agent-work-continuity`,
  `managed-agent-execution`, `agent-task-orchestration` и наблюдаемость.
- Код будущей реализации: `crates/spec` (контракт определения и импорт),
  `crates/metadata` (durable execution/control), `apps/server` (проекция и команды),
  `crates/agentgw` (MCP-паритет), `apps/agent-controller` (границы диспетча),
  `web` (просмотрщик на странице change и раскрытие цепочки).
- Документы: новый change и `openspec/project.md`; существующая постановка ACI
  и статусы её задач не переписываются.
- Зависимости по поведению: согласованный intent/proposal, durable task/run связи,
  coding stages/events, checkpoints, checks/Dev evidence и приёмка. Открытые
  задачи `mvp-ai-programming-path` и ACI остаются самостоятельными; отсутствие
  их доказательств отображается честно, а не компенсируется новым статусом UI.
- Граница V1: один репозиторий, один change на запуск; граф отражает существующие
  исполнители. Нет нового универсального workflow engine, автослияния,
  автоматического изменения принятой спецификации, новых внешних источников
  customer feedback или production-оператора эксплуатации.
