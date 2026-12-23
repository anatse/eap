# Proposal: unify-agent-work-intake-flow

## Why

Единый флоу «поставить работу агенту» разорван на три не связанных между собой
входа, и главный из них ведёт в тупик. Чем подтверждено (файл:строка):

- **Вход-тупик.** Workbench (`web/src/pages/ProposalWorkbenchPage.tsx:105-120`)
  создаёт задачу с тегами `["mvp", "intent-workbench"]`, а диспетчер берёт
  только задачи с тегами `coding`/`explore`/`propose`/`agent:%`/
  `product-process-profile:%` (`apps/server/src/managed_job_intents.rs:785-788`,
  `crates/agent-controller/src/lib.rs:1713-1721`). Задача из «Запустить
  агента» (`web/src/components/RepoShell.tsx:83-88`) и «Новое намерение»
  (`web/src/pages/RepoTasksPage.tsx:366-371`) никогда не получает
  managed-цепочку — подтверждено живой задачей `f84d55c9` («Ожидает запуска»,
  «нет managed-цепочки», 2026-12-23).
- **Гарантированный 409.** Кнопка «Попросить агента» активна по
  `isIntent && isOwner` (`RepoConversationPage.tsx:540`), вызов
  `requestProposal` (:341) не проверяет одобрение, а сервер требует
  human-approval текущей пары intent/spec
  (`crates/metadata/src/conversation.rs:441-445`) — пользователь узнаёт об
  отказе постфактум (диалог `dd9672c3`, 2026-12-23).
- **Workbench не связан с диалогом.** Workbench не создаёт conversation
  session и не имеет intent/spec-версий; approval-цепочка живёт только в
  диалоге (`RepoConversationPage.tsx:507-529`). Два параллельных флоу
  постановки работы без общего контракта.

## What changes

Amend 2026-12-23 по результатам аудита (/home/tolik/projects/MyPlatform/11/analysys.md;
решения владельца D-EXT-01, D-ADOPT-01, D-INTAKE-01…06, D-PAS-01 — см. design.md).

1. Workbench становится фасадом единого флоу: создаёт intent-сессию диалога,
   черновик публикуется как версия intent/spec; задача возникает только после
   human-approval пары, создаётся идемпотентно (ровно одна) и несёт
   repository change trace и утверждённую конфигурацию исполнителя.
2. «Попросить агента» без одобрения текущей пары — disabled с подсказкой;
   общий клиентский гейт покрывает кнопку, обработчик и отправку сообщения
   (включая Enter); 409 недостижим из UI, серверный enforcement сохранён.
3. Три входа документируются как ярлыки одного флоу; расположение не
   меняется. Explore-диалог сохранён.
4. Задачи «Новая задача» и из MR остаются без агентских тегов: агент берёт
   только помеченное.
5. Конфигурация исполнителя — ролевой тег + ECI-пины (Auto Resolution по
   умолчанию); `agent:<name>` — только требование capability, не выбор
   профиля. Выбор в UI (managed/auto/external) и правка тегов — только
   владельцем; утверждённая конфигурация неизменна без нового одобрения.
6. Внешний исполнитель — свободный claim через существующий MCP; managed
   dispatch для таких задач запрещён; различимость human/external задач
   обеспечивается тегом вне managed-фильтра (D-EXT-01).
7. Одобрение исходного намерения и одобрение подготовленной спецификации —
   различные события; первое не разрешает реализацию (D-INTAKE-03).
8. Старые workbench-задачи автоматически не мигрируют: диагностика
   TraceMissing и безопасная повторная постановка (D-INTAKE-06).
9. Adoption OpenSpec исключён из change и передан process-as-spine
   (D-ADOPT-01); инвентаризация обходов B-01…B-25 передана в его задачу 1.1
   (D-PAS-01).

## Impact

- **Capabilities:** `conversation-dialogue` (дельта: REQ-DLG-022…024),
  `managed-agent-execution` (дельта: REQ-MAE-010…011).
- **Код:** `web/src/pages/ProposalWorkbenchPage.tsx`,
  `web/src/pages/RepoConversationPage.tsx`, `web/src/api.ts`; серверных
  изменений не требуется — гейты approval и фильтр диспетчера остаются как
  есть.
- **Зависимости:** нет открытых change'ов, от которых зависит этот.
- **Не входит:** удаление/перенос кнопок входов; диспетчеризация без тегов;
  серверная логика approval.
