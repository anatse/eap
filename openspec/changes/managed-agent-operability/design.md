# Дизайн

## Статус

D0 подтверждён пользователем в текущей сессии. D1–D6 — конкретное предложение для design review, не заявлены принятыми. Рекомендация по сложности: архитектурные развилки уровня Opus → реализация уровня Sonnet; по прямой инструкции пользователя работу ведёт текущая GPT-6, без автоматического перехода на Luna. Этот MR не реализует runtime.

## D0 — публичность: сохранённый контракт

Public внутри организации не заменяет repo ACL. Private default; owner меняет признак, читатель с repo Read читает, участник с Write пишет; propose/approval остаётся owner. Подтверждено пользователем 2026-10-14. Продолжить существующий public-dialogs, не дублировать его tasks. Сначала проверить занятый 2.1 и безопасно восстановить только по отдельной человеческой команде. Приватность проверяется и в change view, ссылках, событиях/SSE и агентских вызовах.

## D1 — диагностика без второго lifecycle

Добавить долговечные bounded diagnostic facts к существующим dispatch intent/task/Run, а не новый универсальный scheduler. Структура: code, stage, observed_at, last_progress_at, retryable, next_action, retry_at, related operation IDs, catalog snapshot/profile/deployment version; детали исключённых кандидатов только ACL-доступные. Пространства причин: selection, configuration, capacity, provider_limit, secret/image, checkout, job_submit/lookup, worker_start, callback/recovery, cancellation. Сетевые ответы маскируются, credentials не попадают в reason.

NoEligibleProfile относится к task, пока Run нет. Если Run уже существует, диагностируется именно его связанный intent/operation; ручной Run без Job не притворяется managed. Нельзя объявлять expired lease или старый created failed только по возрасту. Last progress явно unknown, если runtime её не сообщил. Один backend projection для REST/MCP/UI: реальная причина, стадия, retry time и допустимые действия; transport error не превращается в business outcome.

Альтернатива: только добавить текст summary и автоматически failed через TTL. Дешевле, но стирает временное ожидание, не диагностирует pre-Run task и рискует повторить ещё живую операцию; отвергнуто в предложении.

## D2 — stop/retry/requeue через существующую operation identity

Human command принимает task ID, expected revision, текущий attempt/Run и reason. Требуются имеющиеся repo-права и явное право управления; агент не получает право освобождать чужую claim. Команда: reserve recovery intent CAS → запрет новых dispatch/retry данного поколения → отзыв scoped grant → cancel/lookup только принадлежащей operation → durable подтверждение остановки → terminal прежней попытки и release/reopen согласно актуальным зависимостям → новая попытка с новым поколением. Хранилища, dispatcher и controller используют existing transaction/outbox/lease boundaries, а не одну распределённую транзакцию вокруг HTTP.

API возвращает recovery ID быстро; UI показывает requested/stopping/unknown/confirmed и причины. Repeated command с тем же key даёт тот же результат. Подтверждённо не созданный Job можно закончить без удаления Pod; ambiguous submit требует lookup. Отсутствие инфраструктурного подтверждения не выдаётся за cancelled. Late callback старого поколения не меняет новую работу. Для manual Run предлагается явное finish/abandon с объяснением отсутствия управляемой operation; это не Kubernetes acknowledgement.

Альтернатива: reset status/claim прямо в БД или разрешить release всем. Быстро, но оставляет живой grant/Job/retry; отвергнуто. Обычный claimant release сохраняется для добровольного отказа там, где ownership операции не требует stop; UI различает его и managed recovery.

## D3 — adoption и revision закреплены за версией

Один shared service для REST/MCP: preview approved immutable source → DAG diff/blockers → apply по preview identity/version. Approved intent/spec pair, merged MR identity и содержание tasks.md проверяются на закреплённом commit; ветка — имя навигации, не authority. Если commit/snapshot недоступен, отказ понятен и не ослабляет approval fence. Retry apply идемпотентен; начатые/done task и их history не пересоздаются. Изменение плана явное, добавления/удаления/смена dependencies показаны до apply; конфликт с активной работой требует reconcile, не forced reset.

Для proposal request добавить target change, expected base SHA/hash, mode revision/amendment и request identity. Open proposal: новая версия в тот же связанный MR посредством CAS; updated и created — подтверждённые publication outcomes в worker, REST/MCP/UI. Потерянный ответ сверяется только с publication текущей request lineage. Новый user revision не завершается по старому proposal_created.

Merged change: новый amendment MR поверх актуального master с явным scope/plan diff. Approval новой пары обязателен, выполняющаяся работа сохраняет прежние pins до отдельного решения. UI начинает revision из change/MR и продолжает связанную беседу, а не просит пользователя копировать служебные UUID. Lifecycle integrations 4.54–4.56 не объявляются готовыми этим change.

Альтернатива: каждый запрос пишет новый slug или всегда поправляет старую branch. Первое плодит задачи, второе не работает для merged/closed и молча меняет принятую постановку; отвергнуто.

## D4 — исправить принятое R2 и завершить follow-up

Не вводить новый review lifecycle. Сохранить open → addressed → resolved и мотивированный dismissed. Исполнитель предъявляет reply/addressed с exact evidence SHA; сервер запоминает подтверждённую identity исполнителя через существующую history/Run. Human с существующим правом принятия разрешает/отклоняет, включая созданное им замечание. Reviewer-agent должен быть независим от исполнителя по проверяемой identity; новый grant одного субъекта не является доказательством. Legacy без достаточной атрибуции разрешается человеком.

Offer и call gates worker/gateway/grant/risk согласуются по действию. Follow-up получает read/reply/addressed tools только в scope task/MR/thread; resolve/dismiss не выдаётся coding-исполнителю автоматически. Existing policies HIGH human gate и branch protection сохраняются. UI показывает разрешённые переходы с объяснениями; open → dismissed доступен человеку с reason по уже принятому R2.

Publication/comment/transition получают idempotency identity и CAS state/head; result после lost response lookup, failure до side effect retry. Retry продолжает один MR и один активный follow-up агрегат, включает ещё открытые замечания и checkpoint. Старые поводы не становятся новой работой; новый issue/reopen — отдельный повод. Done/cancelled task не снимает blocking.

Альтернатива: allow все review tools или выключить blocking gate при failed task. Устраняет симптомы ценой принятого разделения исполнения/принятия; отвергнуто.

## D5 — общий бюджет и checkpoint compaction

Перед каждым model POST считать состав final request: canonical instructions/task, source excerpts, conversation, summaries/recent turns, tool schemas, results, pinned stage notes и output reserve. Сначала exact dedup по source/hash/schema identity, canonical MCP result и selection tools текущей стадии; потом deterministic сокращение результатов и сохраняемая summary старой истории. Активные правила/задача сохраняются целиком один раз; незавершённые side effects и tool-call/result пары не теряются. Общая граница определяется context capacity deployment и configurable input budget; 400000 characters не является универсальной нормой стоимости.

Оценённые токены и фактический provider usage различаются; неизвестное не zero. Summary generation, если используется модель, проходит тот же existing ledger/admission и отдельно учитывается; нет второго бюджета. Deterministic compaction должна работать без нового model call; model summary допустима только при явной конфигурации, доступном резерве и сохранённых источниках. Если обязательные части не помещаются, typed context/configuration refusal до POST, а не случайное усечение instructions.

Checkpoint содержит algorithm/schema version, source hashes, original journal range, summary и cursor, pending calls/results, pins и decisions. Restart/retry повторяет этот state без повторного external side effect; mutation actual prompt/checkpoint должна сломать тест. Raw masked journal не переписывается. Приёмка: реальные paired transcripts/requests, prompt bytes/estimated/observed tokens и token cost, качество продолжения, запрет потерянного evidence и отсутствие повторных действий. Конкретный процент экономии не обещается заранее.

Альтернатива: только уменьшить char cap или всегда попросить модель «суммируй всё». Первое не покрывает schemas/system и теряет смысл, второе дорого и может потерять pending side effects; отвергнуто.

## D6 — внешний MCP через run-scoped platform proxy

Org-scoped connection с versioned endpoint/config, supported protocol, secret ref, health и operator tool/effect allowlist. Admin управляет подключением; profile/skill binding выбирает connection version и tools. Start закрепляет mapping alias → connection/tool/schema hash и permitted effects. Новый список tools или schema не расширяет grants существующего Run; несовместимая смена диагностируется. На каждый tools/call proxy повторно проверяет live grant/repo/org/Run/phase и policy, не доверяет model IDs или upstream annotations.

V1 — Streamable HTTP tools/list (с pagination), tools/call, protocol negotiation; использовать rmcp abstractions после proof на настоящем disposable HTTP server. Namespace external tools не конфликтует с platform tools; полная разрешённая inputSchema проверяется сервером даже при компактном представлении модели. Сессии upstream отделены по Run/principal, восстановление транспорта не смешивает пользователей. OAuth/Bearer credentials хранятся отдельно и предназначены нужному upstream; platform grant никогда не передаётся внешнему MCP. Подмена endpoint, SSRF/redirect и доступ к чужому org блокируются согласно operator egress policy; разрешённый внутренний endpoint допустим только после явной регистрации оператором.

Diagnostics содержат connection/version/tool, policy verdict, latency, bounded masked result/error и correlation, но не secret. Side-effect timeout — unknown с reconcile/idempotency, без blanket retry. Отмена Run/отзыв подключения прекращает следующие вызовы; разрешённый ранее pin не отменяет revoke. Responses/resources рассматриваются как данные, не instructions. Model-visible results проходят D5.

Stdio, arbitrary process execution в server, управление полным ресурсным пространством/prompts, wildcard tools по умолчанию и перенос private conversation в upstream не входят V1. Альтернатива — передать worker список URL/секретов и платформенный token: проще, но обходится control boundary и общий аудит; отвергнуто.
