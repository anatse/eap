# MVP-критический путь AI Programming

## Why

Сценарий [`tasks/multiaagent_env/ai-programming.md`](../../../tasks/multiaagent_env/ai-programming.md)
описывает продуктовый цикл, а не только запуск агента: исследование намерения,
согласование OpenSpec change, автономную реализацию, проверку на стенде, цикл
ревью и исправлений, человеческое принятие, `sync/archive` и стоимость change.

Первая версия этого change сузила MVP до цепочки `task → Job → MR`. Это
недостаточно и создаёт ложную готовность:

- `web/src/pages/ProposalWorkbenchPage.tsx` сохраняет текст намерения как
  обычную `agent_task`; это не чат explore/propose, не версионируемый
  `intent.md` и не согласованная постановка;
- `demo/continuity-worker/report-completion.sh` только переводит Agent Run в
  `completed`; он не запускает LLM/harness, не читает код, не меняет checkout,
  не выполняет проверки и не создаёт MR;
- `scripts/run-agent-controller-k8s.sh` запускает именно этот демонстрационный
  worker с пустыми capabilities и tools;
- существующие change'ы хорошо покрывают отдельные механизмы, но не задают
  владельца и критерий завершения всего пользовательского цикла.

Поэтому успешный Kubernetes Job сегодня доказывает доставку и lifecycle, но не
AI Programming. Нужен интеграционный контракт, который не повторяет требования
подсистем, а определяет, как они образуют один принимаемый продуктовый путь.

## What changes

1. Вводится capability `ai-programming-lifecycle` с одиннадцатью сквозными
   требованиями `REQ-AIP-001…011`: единая трасса explore/propose, запуск только
   согласованной версии change, реальный инженерный worker, восстановление без
   таймаута как критерия, уточнение постановки, verify/rework, человеческое
   принятие и архивирование, единая витрина прогресса/стоимости и честный
   end-to-end критерий MVP, долговечный human/agent chat и внутренний пул
   профилей с OpenAI-compatible model transport.
2. MVP начинается с минимального, но настоящего workbench: долговечная сессия
   исследования, источники контекста, версионируемый intent и proposal MR.
   Простая форма, создающая задачу, остаётся полезным прототипом UI, но не
   считается завершённым этапом propose.
3. Управляемый Job обязан запускать реальный coding harness и доводить задачу до
   проверенного commit/MR либо до структурированного блокера. Callback
   `worker_reported_completion` больше не является доказательством реализации.
   MVP использует платформенный agent loop и один HarnessAdapter, который может
   выбирать разрешённые внутренние модели через OpenAI-compatible endpoint;
   endpoint, модель и credential берутся из версии профиля, а не из prompt.
4. MVP включает один настоящий контур verify: репозиторные build/test/lint
   задачи и Dev deployment/verification по фактически развёрнутым версиям.
   IFT, НТ и multi-region остаются за границей MVP.
5. Завершение change определяется состоянием всего графа: задачи, MR, проверки,
   Dev evidence, замечания, решение человека и `sync/archive`. Время ожидания
   само по себе не переводит работу ни в success, ни в failure.
6. План перестраивается в вертикальные срезы с наблюдаемыми артефактами и
   отрицательными проверками; отдельная матрица показывает, какие существующие
   capability переиспользуются и какие пробелы закрывает этот change.
7. Запрос explore и переход слитой постановки к managed coding Job становятся
   явными восстанавливаемыми переходами одной трассы. UI/REST/MCP дают одну
   семантику запроса; coordinator автоматически адоптирует задачи после merge.

## Impact

- Переиспользует без дублирования: `agent-native-sdd`
  (REQ-AGENT-SDD-018…023,027,035…038), `agent-execution-policy`
  (REQ-AEP-004…009), `agent-work-continuity` (REQ-AWC-001…010),
  `managed-agent-execution` (REQ-MAE-001…009),
  `architecture-driven-dev-verification` (REQ-ADV-001…008), `code-review`
  вместе с `review-work-items`, и `agent-observability` (REQ-AOBS-003).
- Блокирующие незавершённые зависимости: `intent-traceability`,
  `agent-profiles-and-access`, `repository-native-build-tasks`; для
  proposal workbench отдельного нормативного change сейчас нет.
- **Блокирует MVP:** [`agent-authored-proposal`](../agent-authored-proposal/proposal.md)
  (`REQ-AAP-001…010`, добавлен 2026-09-25). Шаг «постановка» этого change (задача 3.4)
  реализован как шаблон (`proposal_files`), а не как работа агента: без роли `propose`,
  проверки результата платформой и контекста для задач реализации критерий MVP «агенты сами
  ведут запрос от спеки до развёртывания» не выполним. Финальное доказательство (7.1) и
  приёмка MVP не начинаются, пока не выполнена задача 5.1 того change.
- Затрагивает web workbench и conversation API, проекцию System change,
  отдельный coordinator, каталог внутренних agent/model profiles, managed
  worker image/HarnessAdapter, OpenAI-compatible model transport, Context Pack,
  task/run/MR lifecycle, verification orchestration и агрегированную витрину
  change.
- Не разрешает агенту merge, изменение согласованного intent, расширение grant
  или принятие собственной реализации.
- Не включает IFT/НТ, нагрузочные испытания, автоматическое слияние,
  multi-region и поддержку нескольких реализаций agent loop/HarnessAdapter до
  доказательства первого платформенного loop. Несколько внутренних model
  endpoints за одним OpenAI-compatible transport этой границей не запрещены.
