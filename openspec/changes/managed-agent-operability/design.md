# Дизайн

## Статус

D0 и D1–D6 приняты пользователем 2026-10-14, включая уточнённые D4 (verified identity независимо от subject/grant) и D5 (tools → masking → structured checkpoint → paired quality benchmark). Принятие design не заменяет merge/adoption постановки. Первичные факты и offline replay — [context-research.md](context-research.md). Рекомендация по сложности: архитектурные развилки уровня Opus → реализация уровня Sonnet; по прямой инструкции пользователя работу ведёт текущая GPT-6, без автоматического перехода на Luna. Этот MR не реализует runtime.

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

Сохранить open → addressed → resolved и мотивированный dismissed. Human с существующим правом принятия может resolve/dismiss/reopen своё исходное issue; narrow исправление принятого R2 отделено от введения новой agent identity.

Responsible subject определяет владельца и права, grant — разрешения, stable org-scoped agent_identity_id — зарегистрированного агента, Run/Job — экземпляр попытки. Разные агенты могут иметь один subject и один grant. Managed identity подтверждает доверенный controller binding к зарегистрированному исполнителю; новый Run/Job не создаёт независимость. Внешний агент подтверждает владение отдельным identity credential/key независимо от authorization grant. Label/model/profile/UA/PID или случайный новый id не являются proof. Если агенты разделяют и grant, и identity credential, аутентификационно они одна identity; UI не обещает различить такие процессы.

Сервер сохраняет authenticated fixer identity и exact evidence SHA при addressed; reviewer-agent сравнивается с fixer, не issue author и не shared subject. Смена grant не меняет identity и не расширяет права. Legacy/unverified external agent может reply/addressed; независимое автоматическое принятие не разрешается, человек принимает с existing rights. Identity binding не вводит новые human RBAC permissions.

Offer и call gates worker/gateway/grant/risk согласуются по действию. Follow-up получает read/reply/addressed tools только в scope task/MR/thread; resolve/dismiss не выдаётся coding-исполнителю автоматически. Existing policies HIGH human gate и branch protection сохраняются. UI показывает разрешённые переходы с объяснениями; open → dismissed доступен человеку с reason по уже принятому R2.

Publication/comment/transition получают idempotency identity и CAS state/head; result после lost response lookup, failure до side effect retry. Retry продолжает один MR и один активный follow-up агрегат, включает ещё открытые замечания и checkpoint. Старые поводы не становятся новой работой; новый issue/reopen — отдельный повод. Done/cancelled task не снимает blocking.

Альтернатива: allow все review tools или выключить blocking gate при failed task. Устраняет симптомы ценой принятого разделения исполнения/принятия; отвергнуто.

## D5 — точные tools, masking и общий бюджет

Принят порядок: измерение final request → точные bounded tools и exact dedup → observation masking → structured durable checkpoint и необязательная summary → paired quality benchmark. 303502 reported prompt tokens исследованного Run — сумма 20 POST, максимум одного 27815. Это не окно 300k и не подтверждённый billable расход. Cached/uncached/estimated/reported/unknown различаются; cache экономит оплату, не размер окна.

Перед каждым model POST учитывать canonical instructions/task, excerpts, conversation/state/recent turns, tools schemas/results, pinned notes и output reserve. Common working-agreement context хранится один раз, все scoped rules сохраняются. Renderer выбирает canonical MCP result; двойной content/structuredContent в prompt не подтверждён. Exact dedup опирается на source/hash/schema identity, не сходство текста. 400000 characters не является универсальной нормой стоимости.

Tools сначала: literal/symbol search и range/excerpt read по immutable SHA, path/lines/total/truncated/cursor metadata, compact top5 с expansion, typed bounded formatter до stringify вместо prefix clipping произвольного JSON. Полные observations доступны отдельно. Schema enums/bounds, errors, policy verdict и source attribution сохраняются. Не подменять исторический источник сегодняшним default branch.

Observation masking заменяет только завершённые старые read-only outputs восстановимыми pointers, сохраняя protocol call/result IDs и recent complete turns. Rules/current task/pins/current evidence/latest errors/pending side effects защищены. Window и defaults выбираются по benchmark, не M=5 по одному failed Run. Masking само по себе не ограничивает бесконечную reasoning/action историю.

Structured checkpoint: goal/constraints/decisions/current plan/files+SHAs/checks/open errors/pending actions/next, algorithm/schema version, source hashes, original journal range и cursor. Raw masked journal не переписывается, summary не считается evidence. Deterministic compaction работает без нового model call; model summary только при необходимости, явной конфигурации и доступном резерве через existing ledger/admission. Второго бюджета нет. Restart/retry восстанавливает state, не повторяя подтверждённые side effects. Если обязательные части не помещаются, typed refusal до POST.

Offline replay actual requests дал −20.4% cumulative UTF-8 bytes при agreement dedup и до −46.0% при masking+compact search (последний request −51.3%). Это potential объёма на одном неуспешном transcript, не проверенные token/cost/solve-rate savings. [context-research.md](context-research.md) содержит источники, алгоритм, missing raw observation и ограничения.

Приёмка defaults: paired live coding/explore/propose/advisor, успешные/failed/long traces и held-out задачи; отдельно tools, masking и summary. Измеряются completion/grounding/retention, calls/rounds/latency, actual input/cache/output/summary tokens и цена. Mutation actual prompt/checkpoint обязана сломать защиту pins/pending/evidence. LLMLingua-2 — экспериментальная narrative-кандидатура, не default для code/policies/IDs/schema.

Альтернативы: уменьшить один char cap или суммировать каждый turn. Они не покрывают весь final request, рискуют потерять источник и добавляют inference cost; отвергнуты.

### Дополнение D5, принято пользователем 2026-10-15

Цель — уменьшить стоимость принятого результата при сохранённом качестве. Повод: Run `915609f1-e7d2-4210-ae8c-dde510a5e5bd` сообщает 306206 input и 23964 output tokens за 14 model requests. Его journal seq 41 фиксирует `submit_proposal: updated`, commit `30f83b1977aeb4ff46a0e3c8fcdbefb17763dc8f`, без problems; seq 46 возвращает ту же publication идемпотентно. Финальный `no_proposal` не доказывает отсутствие результата. Usage в журнале не содержит cache counters, reported cost отсутствует; это не доказывает, что upstream не кэшировал запросы. Эти факты дополняют, а не заменяют исследование прежнего Run выше.

**Provider prompt cache.** Deployment объявляет поддержанный provider/transport cache mode и возможность получить cache usage: automatic, explicit, unsupported или unknown; capability подтверждается для конкретной цепочки endpoint/proxy/adapter, не выводится из model slug или строки openai-compatible. Для explicit mode adapter передаёт поддержанные настройки; для automatic сохраняет пригодный повторяемый prefix. Canonical instructions и разрешённые tool schemas сериализуются детерминированно; динамические task/state/messages идут после стабильной части, без перестановки protocol call/result и ослабления актуальных правил. Смена model/deployment, instructions, tool schema/permissions меняет соответствующий cache identity/prefix; stale policy не сохраняется ради hit. Compaction и correctness имеют приоритет над сохранением hit. Provider KV cache снижает оплату/latency, но не сокращает логическое окно контекста; локальная кэшированная сериализация сама по себе не доказывает меньшую оплату.

**Usage и стоимость без потерь.** Проверяется путь provider → proxy → adapter → existing ledger → REST/MCP/UI. Сохраняются masked original usage fields и provider-aware normalization: total input, cache read/hit, uncached/miss, cache write и output; неизвестное остаётся unknown, не нулём. Cached input может уже входить в total input: поля не суммируются повторно. Идемпотентный request key предотвращает двойную запись receipt. Цена содержит currency, источник и версию тарифа/расчёта; без сведений о цене money остаётся unknown. Cache writes, summary и retries входят в existing accounting/admission, второго ledger нет. Если денежный лимит нельзя проверить из-за неизвестного тарифа, применяется явная политика existing admission, а не фиктивная нулевая стоимость.

**Повторные чтения.** Результат read-only tool MAY восстанавливаться из original observation по immutable repo/SHA/path/range/args и версии formatter в допустимой auth scope. Каждое обращение снова проверяет живые права; cache hit не разрешает доступ после revoke и не переносит private observations чужой org/repo. Mutable status, Gate, permissions и branch resolution заново читаются/разрешаются; кэш байтов не объявляет их свежими. Повторная полная выдача того же observation в model history заменяется pointer/expansion с сохранённым source proof. Это продолжение точных tools и dedup в 6.1, не отдельный универсальный cache service.

**Terminal и отсутствие прогресса.** Подтверждённый created/updated текущей publication request завершает фазу до следующего model POST; old publication другой request её не завершает. Потерянный ответ восстанавливается по existing publication identity/checkpoint, а не новой генерацией. Профиль закрепляет пределы model rounds/tool calls, cumulative token/cost admission и активного времени, а также предел повторений без изменения phase state/source/evidence/publication. Последние diagnostics объясняют лимит и next action. Корректные provider waits, восстановление masked source и разрешённый идемпотентный reconcile не считаются автоматически зацикливанием. Unknown side effects не повторяются вслепую; общий chain budget не обнуляется на retry. Число 14 не становится универсальным пределом и смена модели автоматически не разрешается.

**Точечный proposal repair.** Validation возвращает machine-readable missing sources и локализованные проблемы с immutable path/SHA и range, когда он известен. Worker дочитывает недостающее и передаёт bounded patch/section update с expected candidate hash в существующий proposal validation/publication service. Сервис восстанавливает полный кандидат, повторно проверяет все требования и source ledger, сохраняет непричастные разделы и существующие ограничения количества попыток. Repair не создаёт второй slug/MR, не ослабляет grounding и не переписывает полный proposal ради одной ошибки source_not_seen. Stale base отвергается, lost response разрешается через прежнюю idempotency identity. Сериализация публикации использует session-scoped PostgreSQL advisory try-lock на отдельном соединении, поэтому ожидатели не занимают основной DB pool; каждый активный submit временно расходует одно дополнительное соединение, а конфликт получает retryable busy с прежним client_event_id.

**Приёмка.** В дополнение к tools/masking/summary отдельно сравниваются cold/warm cache, изменённый prefix, unsupported/unknown mode и потеря cache fields в proxy. На одинаковых задачах и закреплённых model/profile/tool версиях измеряются качество и стоимость одного принятого результата: весь cumulative input/cache write/read/output/summary, failed attempts/retries, completion, grounding, retention, calls/rounds и latency. Неуспехи и неизвестная стоимость показываются отдельно и не исключаются для улучшения отчёта; aggregate cohort cost делится на число принятых результатов, а при нуле результатов не подменяется cost одного успешного Run. Числовой target экономии устанавливается после baseline, без обещаний 80–90% и без переноса несопоставимого benchmark на 57k. Terminal/repair проверяется настоящим worker path на exact rebuilt image digest, не одним unit fixture.

Источники для выбора проверок, не evidence текущего endpoint: [DeepSeek context caching](https://api-docs.deepseek.com/guides/kv_cache/) описывает automatic caching и hit/miss usage; [Claude prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching) — explicit caching и раздельные cache read/write counters. Реальный configured proxy может отличаться; это проверяется в 6.5. Альтернативы «один cache=true для любого compatible endpoint», «cache заменяет compaction», «уменьшить число раундов без диагностики прогресса» и «сразу сменить модель» отвергнуты.

### Дополнительная идея пользователя: Python/code execution

После принятия D1–D6 пользователь предложил Python в образе для скриптов вместо множества самостоятельных tool calls. Это открытый вариант, не принятое расширение contract и не prerequisite задач 6.1–6.4. Один interpreter без model-callable execution tool проблему не решает. Исследовать bounded sandbox с run-scoped MCP facade: циклы/фильтрация локально, model получает компактный result, авторизация/аудит/revoke/pins остаются платформенными. Сравнить с typed batch tools по цене, качеству и восстановлению side effects; конкретную среду/права вынести на отдельное решение до реализации.

## D6 — внешний MCP через run-scoped platform proxy

Org-scoped connection с versioned endpoint/config, supported protocol, secret ref, health и operator tool/effect allowlist. Admin управляет подключением; profile/skill binding выбирает connection version и tools. Start закрепляет mapping alias → connection/tool/schema hash и permitted effects. Новый список tools или schema не расширяет grants существующего Run; несовместимая смена диагностируется. На каждый tools/call proxy повторно проверяет live grant/repo/org/Run/phase и policy, не доверяет model IDs или upstream annotations.

V1 — Streamable HTTP tools/list (с pagination), tools/call, protocol negotiation; использовать rmcp abstractions после proof на настоящем disposable HTTP server. Namespace external tools не конфликтует с platform tools; полная разрешённая inputSchema проверяется сервером даже при компактном представлении модели. Сессии upstream отделены по Run/principal, восстановление транспорта не смешивает пользователей. OAuth/Bearer credentials хранятся отдельно и предназначены нужному upstream; platform grant никогда не передаётся внешнему MCP. Подмена endpoint, SSRF/redirect и доступ к чужому org блокируются согласно operator egress policy; разрешённый внутренний endpoint допустим только после явной регистрации оператором.

Diagnostics содержат connection/version/tool, policy verdict, latency, bounded masked result/error и correlation, но не secret. Side-effect timeout — unknown с reconcile/idempotency, без blanket retry. Отмена Run/отзыв подключения прекращает следующие вызовы; разрешённый ранее pin не отменяет revoke. Responses/resources рассматриваются как данные, не instructions. Model-visible results проходят D5.

Stdio, arbitrary process execution в server, управление полным ресурсным пространством/prompts, wildcard tools по умолчанию и перенос private conversation в upstream не входят V1. Альтернатива — передать worker список URL/секретов и платформенный token: проще, но обходится control boundary и общий аудит; отвергнуто.

## Решение по общему active-time budget

Пользователь подтвердил: `deadline_seconds` корневого pinned profile — единый лимит активного времени всей managed retry chain. Для лимита суммируется только длительность каждого Agent Run от `started_at` до `finished_at`; пауза между Run, в том числе ожидание provider retry, не учитывается. Если timestamp любого Run в цепочке отсутствует, продолжение останавливается с durable диагностикой: неизвестное время не считается нулём. Cache не меняет этот лимит.
