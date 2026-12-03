# Почему managed-работа должна быть объяснимой и восстанавливаемой

## Why

Проверен Git master `69f91e1a5cec549aa2ac9a387b9094ee075aa827`; обслуживающий backend сообщает `165a73db1a376639e76addeecbdadb0a626a73b6`, built_at 2026-10-14T11:53:49Z, schema_head 0204. Различие версий не позволяет выдавать чтение master за воспроизведение на Dev. Полный анализ и границы доказательства — [investigation.md](investigation.md).

1. Выбор без подходящего профиля уже пишет task waiting, но отказ каталога, process binding и reserve нередко заканчивается только tracing: `apps/agent-controller/src/lib.rs:3670`, `:3677`, `:3711`, `:3747`, `:3770`. После создания Run ещё остаются точки отказа: `:3834`, `:3855`, `:3881`.
2. Backend публичности есть (`apps/server/src/conversations.rs:140`, `:151`); список по-прежнему только свой (`:191`), UI не использует visibility. Existing public-dialogs 2.1 удерживает Run `9fcf5272-3b62-44f6-991d-57713e2377ff` в running с 2026-10-09, следующие задачи blocked. Продолжаем существующий change, не заводим дубли.
3. MCP adoption читает mutable proposal branch после merge: `crates/agentgw/src/tools/spec_change.rs:496`. Release меняет только claim/status и доступен лишь claimant: `crates/metadata/src/agent_task.rs:965`. Это не доказательство остановки прежнего исполнителя.
4. Публикация revision уже поддержана сервером (`crates/agentgw/src/tools/proposal.rs:272`), но worker считает terminal только created, не updated (`apps/agent-controller/src/worker_propose.rs:327`, `:353`), UI отслеживает только proposal_created (`web/src/pages/RepoConversationPage.tsx:153`). Явного выбора редактируемого change/base revision нет.
5. Worker не предлагает post_comment/transition_review_task (`apps/agent-controller/src/worker.rs:1019`, `:1594`, `:3320`). Metadata запрещает resolve автору замечания (`crates/metadata/src/commit_comment.rs:137`), хотя R2-B требует независимость от исполнителя исправления. UI не предлагает dismiss для open issue (`web/src/pages/MergeRequestDetailPage.tsx:878`).
6. В coding default 400000 символов и обрезание только старых tool results (`apps/agent-controller/src/worker.rs:51`, `:91`, `:3245`). Реальный Propose Run `7f0eec90-fe43-4478-8524-4b654c437291`: 20 model requests, 303502 reported prompt tokens, no_proposal. Схемы, весь диалог и история требуют общего измерения. Дублирование content/structuredContent в model prompt не подтверждено: renderer уже выбирает structuredContent.
7. У worker один платформенный MCP client и фиксированные role allowlists. Организационного каталога внешних MCP, run-pinned proxy scope и отзыва доступа нет в исследованном пути. Добавление требует отдельного контракта доверия.

## What changes

- Долговечная диагностика ожидания и старта: причина, стадия, last progress, next action, время следующей попытки, версия каталога/профиля и связанные task/run/operation; REST/MCP/UI показывают одни факты.
- Безопасные cancel/retry/requeue: сначала запрет новых dispatch, отзыв прав и подтверждённая остановка старой операции; затем новая попытка. Unknown остаётся unknown.
- Adoption с preview DAG и блокеров, immutable source и единым REST/MCP сервисом. Удалённая слитая ветка не ломает подтверждённую постановку.
- Явное действие «Изменить постановку»: выбор существующего change и версии, CAS, revision в тот же открытый MR; для слитой постановки отдельный amend MR. Старые approvals и выполняющиеся задачи не переносятся молча.
- Восстанавливаемое ревью: ответ агента и addressed на связанном MR; человек подтверждает исправление или мотивированно dismiss; повтор не плодит комментарии/Job; ошибка видна и повторима. Blocking gate сохраняется.
- Общий бюджет контекста для coding/explore/propose/advisor с подсчётом всех составляющих, устранением повторов и сохраняемой compaction; raw evidence не переписывается. Дополнение D5 принято пользователем 2026-10-15: provider-aware prompt cache со стабильным prefix; полные cached/uncached/write/output/cost receipts через existing ledger; terminal/no-progress limits и bounded proposal repair. Приёмка сравнивает качество и полную стоимость принятого результата, включая failed attempts и retries; unknown остаётся unknown.
- Организационные подключения внешних MCP через платформенный proxy с разрешённым набором tools, отдельными credentials, закреплением на Run, журналом и отзывом. V1: Streamable HTTP tools; arbitrary stdio в сервере не входит.

## Impact

Затронуты managed-agent-execution, agent-run-liveness, agent-task-history, agent-native-sdd, agent-authored-proposal, code-review, agent-coding-iteration, разговорные API/UI и новая capability managed-agent-operability. Код: crates/metadata, crates/agentgw, crates/spec, apps/server, apps/agent-controller, web; руководства 04/11/13.

Опирается на принятые agent-working-agreement, agent-native-sdd, agent-run-liveness и model-limit-continuation; соблюдает ратифицированные R1–R4 review-work-items. Public UI выполняется существующими задачами public-dialogs 2.2 → 2.3 → 3.1 → 3.2 после завершения 2.1, в согласованной пользователем границе org + repo ACL. Их claims не присваиваются этой постановкой.

Не меняет implementation/evidence задач ai-product-lifecycle-workbench 4.47/4.50/4.48/4.49 и budget ledger; зависимые breaker/probe и lifecycle propose 4.54–4.56 не объявляются построенными. Пересечение code-review с 4.49 проверяется перед claim; recovery здесь не реализует circuit breaker. Shared runtime не перезапускается агентом.

D0–D6 приняты пользователем 2026-10-14, включая уточнённые identity независимо от shared subject/grant и порядок tools → masking → checkpoint → quality benchmark; см. [design.md](design.md) и [context-research.md](context-research.md). Это ещё не реализованный продукт. Новые контракты требуют merge/adoption до реализации; дефекты существующих R2/DLG/AAP покрываются focused red/green на настоящих артефактах. Идея Python/code execution добавлена отдельно как открытый вариант исследования, без принятия runtime-контракта.
