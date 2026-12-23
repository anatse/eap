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
  managed-цепочку — подтверждено живой задачей `f84d55c9`.
- **Гарантированный 409.** Кнопка «Попросить агента» активна без проверки
  одобрения (`RepoConversationPage.tsx:540,341`), сервер требует
  human-approval текущей пары (`crates/metadata/src/conversation.rs:441-445`).
- **Workbench не связан с диалогом.** Нет сессии, версий intent/spec и
  approval-цепочки (`RepoConversationPage.tsx:507-529`).

## What changes

Amend 2026-12-23 по аудиту (analysys.md) и Owner Review (R-00…R-09).

1. Workbench — фасад единого флоу: intent-сессия, черновик как версия,
   единая операция «Одобрить и запустить», идемпотентно ровно одна связанная
   задача с repository change trace.
2. Общий клиентский гейт proposal-request на всех путях (кнопка, обработчик,
   сообщение/Enter); клиент предотвращает заведомо недопустимые запросы,
   серверный отказ при конкурентном устаревании сохраняется.
3. Три входа — ярлыки одного флоу; explore сохранён; расположение не меняется.
4. Задачи «Новая задача» и из MR — без агентских тегов: агент берёт только
   помеченное.
5. Конфигурация исполнителя — ролевой тег + ECI-пины (Auto по умолчанию);
   первичный запуск после одобрения намерения — роль Propose; `agent:<name>`
   — только требование capability; информационные метки отделены от
   конфигурации; утверждённая конфигурация неизменна без нового одобрения.
6. Внешний исполнитель — свободный claim через существующий MCP; маркер
   external несовместим с managed-тегами/пинами; managed dispatch запрещён.
7. Одобрение намерения и одобрение спецификации — различные события.
8. Старые workbench-задачи: диагностика TraceMissing, повторная постановка,
   без автомиграции и автозапуска.
9. Adoption исключён и передан process-as-spine; инвентаризация обходов
   B-01…B-25 передана в его задачу 1.1.

## Impact

- **Capabilities:** `conversation-dialogue` (дельта: REQ-DLG-022…025 —
  четыре требования), `managed-agent-execution` (дельта: REQ-MAE-010…013 —
  четыре требования); всего восемь требований.
- **Код:** фронтенд — `ProposalWorkbenchPage.tsx`,
  `RepoConversationPage.tsx`, `api.ts`; сервер — идемпотентный переход
  approval → task, расширение proposal-request одобренной конфигурацией
  (назначение одобрения, режим, роль, requested configuration), диагностика
  TraceMissing (`conversations.rs`, `agent_tasks.rs`,
  `crates/metadata/src/conversation.rs`). Гейты approval и фильтр
  диспетчера не меняются.
- **Зависимости:** нет открытых change'ов, от которых зависит этот.
  Передаёт материалы в process-as-spine (adoption, инвентаризация обходов).
- **Не входит:** перенос кнопок входов; adoption; диспетчеризация без тегов;
  серверная логика approval; адресное назначение внешним агентам; вход в
  ai-product-lifecycle (process-as-spine).
- **Покрытие:** F-01…F-17 и R-00…R-09 — coverage.md (F-10, F-16, F-17
  отложены в process-as-spine).
- **Критерий приёмки:** связанный Agent Run с корректной трассировкой и
  утверждённой конфигурацией; отсутствие managed-запуска для external и
  человеческих задач; ключи чеклиста (section+number) семантически
  соответствующих задач сохранены — 6 existing, 5 added, 0 потерянных.
