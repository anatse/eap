# Design: intent-to-delivery-short-path

## Основание

S0 зафиксировал существующие механизмы и разрывы между ними (S0-аудит,
analysys.md ревизии 23d641a13 приостановленного change'а
unify-agent-work-intake-flow). Новое исследование не проводится; реализация
переиспользует существующие сущности: conversation_session/conversation_event,
conversation_version_approval, conversation_proposal_request,
spec_change/spec_execution_plan, repository_change, agent_task,
managed_job_intent, agent_run, mr_status_check, merge_request,
repository_change_acceptance.

## Решения

**D1. Основной вход — Conversation UI; исследование не теряется (ITD-R01).**
Действие «Сформировать намерение» доступно владельцу в Conversation UI. Если
обсуждение шло в Explore-сессии, действие создаёт связанную Intent-сессию
(REQ-ITD-001), сохраняет provenance-связь с исходной беседой и переносит
контекст исследования; режим исходной сессии не меняется. Если сессия уже
Intent без пары версий, действие публикует пару в ней. Повторное действие
возвращает ту же целевую сессию и не плодит версии. Прямой старт с Intent
не отличается по дальнейшему пути.

**D2. Первая версия публикуется реальной owner-scoped операцией.**
Минимальная серверная добавка принимает черновик intent/spec из Conversation
UI, вычисляет реальные content-hash тем же способом, что и существующий
propose-путь (crates/agentgw/src/tools/proposal.rs:884-897), записывает
provenance-событие и обновляет пару сессии через существующее хранилище
conversation. Она не создаёт approval и не принимает клиентские SHA;
агентский токен её вызвать не может. Human-approval точной пары остаётся
обязательным (apps/server/src/conversations.rs:1285-1299,1344-1350);
изменение версии инвалидирует одобрение.

**D3. Proposal после одобрения идёт существующим путём.**
После human-approval кнопка запроса агента вызывает существующий
proposal-request; задача с ролевым тегом propose уходит контроллеру, роль
propose и Auto Resolution разрешаются существующим каталогом. Агент
публикует подготовленный proposal MR через существующий submit_proposal.
Новых ролей, очередей и scheduler'ов нет. Одобрение намерения и одобрение
подготовленной спецификации остаются разными точными парами (REQ-ITD-002).

**D4. «Начать реализацию агентами» — явное действие в Change View (ITD-R02).**
После отдельного одобрения подготовленной спецификации и merge proposal
существующий auto-adoption создаёт change, plan и DAG, а change остаётся в
SDEL held. В Change View владелец выбирает adopted-задачи реализации и
нажимает «Начать реализацию агентами». Идемпотентная owner-scoped операция
(REQ-ITD-004) добавляет выбранным adopted-задачам существующий ролевой тег
coding (только если у задачи нет более специфичного agent:*/product-process-*
пина), сохраняя существующие теги, ECI-пины, DAG, repository change trace и
индивидуальные hold. Операция не меняет execution_release, не создаёт
задач/intent/run и не назначает задачи без spec_change_task_id (человеческие
задачи); отсутствие агентской роли означает отсутствие назначения. Dispatch
происходит только после существующего человеческого SDEL release.

**D5. SP-3 не вводит новых операций.**
Managed coding Run, commit/MR, validation-autostart, Check Run, review/merge
gate, acceptance/archive и Dev verification остаются существующими
механизмами. Acceptance с conversation сохраняет Dev verification
(apps/server/src/mvp_acceptance.rs:423-514); для M1/M2 административно
готовится минимальный изолированный Dev-стенд. Разрешённая ручная настройка —
только до старта пользовательского сценария; внутри сценария curl/MCP/SQL/
терминал не используются.

**D6. Явное временное исключение из PDD-D9.**
Назначение coding после adoption — ограниченное исключение (REQ-ITD-004):
работа запускается существующим ролевым тегом, а не стадией
process-as-spine. Исключение касается только действия «Начать реализацию
агентами» и не создаёт второго источника истины. Целевой механизм —
process-as-spine: adopt создаёт исполнение и стадию coding, intent создаётся
по стадии, тег остаётся только подсказкой профиля.

**Механизм удаления временного решения.** Когда process-as-spine станет
доступен, adopt начнёт создавать execution+stage coding, а запуск перейдёт
на stage-driven intent. Действие «Начать реализацию агентами» либо удаляется,
либо делегирует запуск стадии без записи transitional-тега; transitional-ветка
не остаётся вторым путём. Критерии удаления: 100 % новых задач имеют
execution+stage, 100 % intent созданы стадией coding, ролевой тег coding вне
стадии не получает intent.

## Минимальный состав изменяемых файлов

**SP-1:**
- web/src/pages/RepoConversationPage.tsx — действие «Сформировать
  намерение», черновик/подтверждение, переход из Explore, переход к proposal
  MR после одобрения;
- web/src/api.ts — вызов публикации первой версии;
- apps/server/src/routes/conversations.rs — owner-scoped маршрут публикации;
- apps/server/src/conversations.rs — публикация первой пары, provenance,
  связь с исходной беседой;
- crates/metadata/src/conversation.rs — только необходимый owner-scoped
  вызов/чтение контекста поверх существующего хранилища (при необходимости).

**SP-2:**
- Change View (web/src/pages) — выбор задач реализации и действие «Начать
  реализацию агентами»;
- apps/server/src/agent_tasks.rs или managed dispatch — идемпотентная
  owner-scoped операция назначения (REQ-ITD-004).

**Тесты:** серверные process-тесты на переход из Explore, публикацию версии
от владельца и идемпотентное назначение coding; UI-сборка и изолированные
интеграционные проверки без платных вызовов.
