# Proposal: intent-to-delivery-short-path

## Why

Решение владельца (2026-12-23): переключение на Intent-to-Delivery Short Path.
Change unify-agent-work-intake-flow приостановлен (MR d17c2983-59a8-45bb-adb4-3a927aff728c
открыт, не слит; 6 принятых задач не заявлены и не исполняются; branch
unify-agent-work-intake-flow-amend сохранён).

Основание — выполненный аудит постановки S0 (analysys.md, ревизия 23d641a13,
изменение unify-agent-work-intake-flow-amend), без повторного исследования
архитектуры. Ключевые подтверждённые факты S0, на которые опирается этот change:

- диспетчер берёт задачи только с ролевыми тегами и пинами
  (apps/server/src/managed_job_intents.rs:785-788,
  crates/agent-controller/src/lib.rs:1713-1721);
- сервер требует human-approval пары intent/spec перед proposal-request
  (crates/metadata/src/conversation.rs:441-445);
- approval-цепочка intent/spec живёт в диалоге
  (web/src/pages/RepoConversationPage.tsx:507-529).

## What changes

Минимальный сквозной пользовательский сценарий: владелец в UI самостоятельно
проходит от описания идеи до implementation MR, автоматических проверок и
принятия изменений. Только существующие сущности и механизмы EAP: conversation
UI, intent/spec-версии с human-approval, proposal-request с ролью `propose`
и Auto Resolution, approval → merge proposal MR → auto-adoption, Change View,
claimable задачи, managed dispatch роли `coding`, validation-autostart,
человеческое review/merge, Dev verification.

- **SP-1. Диалог → намерение → proposal.** Существующий Conversation UI как
  вход; обсуждение и контекст исследования сохраняются при переходе к
  намерению: из Explore-сессии создаётся связанная Intent-сессия
  (неизменяемые режимы сохраняются, переносятся контекст и provenance),
  прямой старт с Intent остаётся; действие «Сформировать намерение»
  публикует первую реальную версию intent/spec (без ручного REST-ввода,
  фиктивных SHA и предварительного git-коммита; допускается минимальная
  серверная добавка); human-approval точной версии сохраняется с
  инвалидированием при изменении версии; далее существующий
  proposal-request с ролью `propose` и Auto Resolution ведёт к proposal MR.
- **SP-2. Утверждённая спецификация → реализация.** Существующие approval,
  merge proposal и auto-adoption; раздельные одобрения намерения и
  спецификации; после adoption — переход в существующий Change View; действие
  «Начать реализацию агентами» назначает явно выбранным владельцем задачам
  реализации managed-исполнителя с ролью `coding` и Auto Resolution;
  отсутствие агентской роли означает отсутствие назначения — невыбранные и
  явно человеческие задачи (включая созданные adoption'ом) сохраняют
  состояние; существующие теги, ограничения, ECI-пины, repository change
  trace, DAG и индивидуальные hold сохраняются; конфигурация установлена до
  разрешения dispatch; человеческий SDEL release обязателен;
  повторное нажатие не создаёт дубликатов задач, intent и запусков.
- **SP-3. Реализация → проверяемый результат.** Реальный managed coding Run и
  worker; implementation MR с корректной трассировкой; штатные
  validation-autostart и обязательные проверки на актуальном SHA; переход
  пользователя к MR и результатам проверок; human review и merge со всеми
  действующими гейтами; для полной acceptance — действующие требования
  Dev verification (при необходимости минимальный изолированный Dev-стенд).

**Вне scope:** переработка ProposalWorkbenchPage и унификация трёх входов;
ручной выбор профилей/deployment/внешних агентов; расширенное редактирование
тегов; миграция старых задач; автоматизация review/rework; единое рабочее
пространство; process-as-spine и полный stage-driven scheduler. Блокирующая
зависимость устраняется минимально, с обоснованием в design.md.

**Архитектурное ограничение:** переходное назначение `coding` после adoption —
явное ограниченное исключение из PDD-D9 (REQ-ITD-004); целевой механизм
замещения — process-as-spine. Запрещены: прямые исправления БД, фиктивные
Evidence, обход approval, отключение обязательных проверок, расширение
полномочий агента, автоматическое снятие индивидуальных hold.

### Переиспользуемые существующие операции

- Conversation UI + intent/spec-версии + human-approval (conversation-dialogue);
- proposal-request, роль `propose`, Auto Resolution;
- approval → merge proposal MR → auto-adoption (spec-change-adoption);
- Change View, claimable задачи, DAG, repository change trace;
- managed dispatch по ролевым тегам, validation-autostart, обязательные
  проверки, human review/merge, Dev verification.

### Новые операции (без них путь невозможен)

1. «Сформировать намерение»: публикация первой версии intent/spec из UI
   диалога без предварительного git-коммита владельца (минимальная серверная
   добавка «предложить версию от владельца» при необходимости — тот же
   кандидат, что D1 приостановленного change).
2. «Начать реализацию агентами»: идемпотентное managed-назначение с ролью
   `coding` и Auto Resolution явно выбранным владельцем задачам реализации
   после adoption (исключение из PDD-D9, REQ-ITD-004).

### Минимальный состав изменяемых файлов (оценка)

- web/src/pages/RepoConversationPage.tsx (действие «Сформировать
  намерение», переход из Explore, гейт approval);
- web/src/api.ts (контракт публикации версии);
- web/src/pages/ChangeView* (переход после adoption, «Начать реализацию
  агентами»);
- apps/server/src/conversations.rs (публикация версии от владельца и
  связанная Intent-сессия из Explore — при необходимости);
- apps/server/src/agent_tasks.rs или managed dispatch (идемпотентное
  назначение coding, REQ-ITD-004);
- tests: серверные process-тесты на переход из Explore, публикацию версии
  от владельца и идемпотентное назначение coding.

### Пересечения с приостановленным change

- REQ-DLG-022/023 (публикация версии, гейт approval) — SP-1 переиспользует
  те же механизмы; серверная добавка D1 — общая. Реализация SP-1 не включает
  фасад Workbench и унификацию трёх входов.
- REQ-MAE-010/012 (ролевой тег + пины, неизменность утверждённой
  конфигурации) — SP-2 опирается на них; ничего не переопределяет.
- Задачи 1.1–3.1 приостановленного change не выполняются и не дублируются;
  при возобновлении unify-agent-work-intake-flow пересечение сводится к
  общей серверной добавке публикации версии.

### Механизм удаления временного решения (REQ-ITD-004)

Исключение из PDD-D9 живёт только в этом change: когда process-as-spine
даёт stage-driven назначение `coding` после adoption, задача этого change'а
удаляет REQ-ITD-004 и серверный путь исключения; факт фиксируется
record_decision на удалении. До того момента REQ-ITD-004 помечен как
переходный в тексте требования.

### Оценка по этапам

- **SP-1:** небольшой фронтенд + возможно один серверный endpoint; 2–4 дня.
- **SP-2:** идемпотентное назначение + переходы UI; 2–4 дня.
- **SP-3:** в основном существующие механизмы + проверка трассировки и
  проверок на актуальном SHA; 1–3 дня.

### Готовность инфраструктуры (по фактическому preflight 2026-12-23)

- Propose: готова (proposal-request + Auto Resolution работают, подтверждено
  S0 и принятыми change'ами).
- Coding: готова (managed dispatch по ролевым тегам, worker, лимиты);
  недостающее — только идемпотентное назначение после adoption (SP-2).
- Validation: готова (validation-autostart наблюдался на каждом push,
  обязательные проверки architecture/conformance и spec/traceability
  выполняются на актуальном SHA, Merge Gate passing; образ
  e2e-validation в локальном registry).
- Контроллер/Kubernetes/worker: agent-controller 2/2 Running, worker-образ
  managed-agent-worker в registry, pulls без ошибок.
- Профили Explore/Propose/Coding и их deployment/runtime assignment:
  **не доказаны** — админ-доступ к каталогу профилей у агента отсутствует;
  работоспособность подтверждена только по поведению прошлых run'ов.
- Dev verification binding: **не готов** — ни одного Dev-verification
  Evidence, стенд не развёрнут; для полной acceptance M1/M2 нужен
  минимальный изолированный Dev-стенд (административная подготовка).
- execution_release приостановленного unify change не подтверждён и новый
  change не блокирует.

### Ожидаемые модельные запуски и бюджет M1 (предварительно)

Оценка предварительная и учитывает возможные Explore-прогоны, повторные
Propose-запуски (правки после ревью) и штатный AI Review:

- 1–2 propose-run (первичная постановка + возможная доработка);
- 1–2 explore-run (контекст при переходе из Explore);
- 1–2 coding-run (реализация hello.sh + одна возможная коррекция);
- AI Review на implementation MR (штатный, управляется существующей
  конфигурацией).

Итого порядка 3–6 оплачиваемых managed-запусков; численный бюджет в
токенах/стоимости не подтверждён (usage receipts прошлых run'ов пусты) —
фиксируется после первого прогона с включённой записью usage, до M2.

## Impact

- **Capabilities:** новая `intent-to-delivery-short-path`
  (REQ-ITD-001…004); существующие спецификации не изменяются.
- **Код:** web/src/pages/RepoConversationPage.tsx, web/src/api.ts,
  ChangeView, apps/server/src/conversations.rs (при необходимости),
  сервер назначения coding (REQ-ITD-004).
- **Зависимости:** не зависит от открытых change'ов; пересекается с
  приостановленным unify-agent-work-intake-flow (см. выше); REQ-ITD-004 —
  временное исключение до process-as-spine.
- **Контрольные сценарии:** M1 (hello.sh + ci/demo/greeting) и M2 (небольшое
  веб-приложение с экспортом отфильтрованных данных в CSV); после старта
  пользовательского сценария ручные действия (curl/MCP/SQL/терминал/локальный
  агент) не допускаются; предварительная административная настройка допустима.
