# Уточнение решений после ответа пользователя

Исследование выполнено после первого ответа пользователя; затем 2026-10-14 пользователь принял уточнённые D4/D5 вместе с ранее принятыми D1/D2/D3/D6. Ниже сохранены факты и границы offline proof. Runtime этих контрактов ещё не реализован; design acceptance не заменяет merge/adoption.

## D4: принятая уточнённая граница

Responsible subject отвечает за права/владение, grant — за разрешения, Run/Job — за попытку. Ни одно из них само по себе не является постоянной identity агента. Текущий auth PAT scope содержит repo/path/tools/run, а проверенная атрибуция комментария хранит kind/grant/run; отдельная проверенная agent identity в исследованном auth/comment пути не найдена (crates/auth/src/pat.rs:91, :328; crates/metadata/src/commit_comment.rs).

Предлагается stable org-scoped agent_identity_id, зарегистрированный уполномоченным пользователем и подтверждаемый платформой независимо от grant. Для managed worker identity привязана доверенным controller к зарегистрированному исполнителю; Job UID/Run различают экземпляры, но не создают автоматическую независимость между перезапусками одного агента. Для внешнего клиента — отдельное подтверждение владения credential/key зарегистрированной identity. Самодекларированные name/model/profile/UA/PID или случайный новый agent_id не достаточны. Shared grant допустим для разных подтверждённых identity; смена grant не меняет identity. Если разделены и grant, и identity credential, различить процессы аутентификационно невозможно — они выступают одной identity. Это ограничение называется явно.

Сервер фиксирует addressed_by_agent_identity_id с исходной authenticated attribution/evidence, resolve сравнивает reviewer identity с fixer, не issue author и не владельцем subject. Человек с правом принятия может принять собственное issue. Legacy/external без подтверждённой identity могут reply/addressed; независимое автоматическое resolve не предоставляется, доступно принятие человеком. UI labels и trust proof различаются. Принята отдельная identity binding без расширения human RBAC.

## D5: факты повторного чтения реального журнала

Run 7f0eec90-fe43-4478-8524-4b654c437291, 77 journal entries. Все 20 model_request и 20 model_response доступны. Один tool_call body (seq 20, 1051946 bytes) недоступен из-за bounded truncation, не из-за отключенного journal; следующий model_request содержит уже ограниченное наблюдение. Его name/arguments подтверждаются preceding model_response, но полный raw output в replay не восстанавливался.

Sum reported prompt_tokens = 303502; maximum одного запроса = 27815; последний = 24493. 303502 — cumulative input по 20 POST, не одно context window. Cache hit/miss usage отсутствует. В 8/20 responses reported total_tokens не равен prompt_tokens+completion_tokens; это наблюдение о полях proxy, а не доказательство фактического счета. Estimated / reported / billable разделяются; новая цена и точная экономия токенов не объявляются.

Последний prompt: tool content 78698 characters из 81434 message content characters (96.6%); это доля символов content, не доля токенов или всего JSON. Было 20 semantic_search_files, 3 semantic_search_architecture, 9 get_file_content (8 usable tool bodies + один bounded missing), 3 scoped agreement. Нет идентичных повторов аргументов, но много сменяющихся поисковых запросов. Offered tool list не содержит literal search_code и range/excerpt read. Реальные file reads в recorded MCP arguments не задают ref. Поэтому историческое чтение default branch нельзя объявлять immutable source evidence.

Worker Propose ограничивает результат 6000 символами (worker_propose.rs:73, :343). renderer для произвольного file response сериализует structuredContent, затем обрезает prefix. Это может отрезать нужный символ в середине/конце файла и metadata path/ref/range; schema errors и отсутствие доказательства не должны скрываться успешным transport result. Двойной TextContent/structuredContent в model prompt не подтверждён: текущий renderer выбирает одну structured форму.

## Первичные источники и вывод

[The Complexity Trap](https://arxiv.org/html/2508.21433v2) сравнивает observation masking и LLM summaries на SWE-agent/SWE-bench Verified. Masking старых observations сохраняет рассуждения/действия и последние M rounds; в main experiment M=10. Исследование поддерживает дешёвый baseline masking; результаты зависят от модели, автоматической гарантии нашей платформе нет. Masking замедляет рост, но не ограничивает бесконечную reasoning/action историю.

[Anthropic context engineering](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents): retrieval по лёгким указателям, compaction и structured notes. Это подтверждает применимость anchored state + recent complete turns, но не доказывает качество наших summary. [Tools engineering](https://www.anthropic.com/engineering/writing-tools-for-agents): scoped search, compact/detailed results, измерение ошибок/завершений, held-out проверки. Для нашей системы — сначала точные результаты с источником, затем compression.

[LLMLingua-2](https://arxiv.org/abs/2403.12968): encoder/token classification для extractive natural-language compression; опубликованные benchmarks не являются доказательством сохранности Rust/SQL/JSON schemas/IDs и workflow side effects. Как default для исходников/прав/диагностики не предлагается; можно сравнить отдельно на безопасных narrative observations, считая dependency/inference cost.

## Offline replay: что действительно исполнено

Преобразованы сохранённые request messages+tools, без новых provider POST. UTF-8 bytes измеряются у JSON({messages,tools}) для каждого из 20 requests и суммируются; это не tokenizer estimate. Original baseline = 1217877 bytes cumulative, final = 106967 bytes. Replay variants:

[
  {
    "variant": "baseline",
    "cumulative_request_bytes": 1217877,
    "saved_percent": 0,
    "last_request_bytes": 106967,
    "last_saved_percent": 0,
    "wire_pairing_preserved": true,
    "system_user_unchanged": true,
    "recent_window_unchanged": true
  },
  {
    "variant": "agreement_dedup",
    "cumulative_request_bytes": 969737,
    "saved_percent": 20.4,
    "last_request_bytes": 93907,
    "last_saved_percent": 12.2,
    "wire_pairing_preserved": true,
    "system_user_unchanged": true,
    "recent_window_unchanged": true
  },
  {
    "variant": "mask_last_10_rounds",
    "cumulative_request_bytes": 887908,
    "saved_percent": 27.1,
    "last_request_bytes": 71207,
    "last_saved_percent": 33.4,
    "wire_pairing_preserved": true,
    "system_user_unchanged": true,
    "recent_window_unchanged": true
  },
  {
    "variant": "mask_last_5_rounds",
    "cumulative_request_bytes": 751715,
    "saved_percent": 38.3,
    "last_request_bytes": 60686,
    "last_saved_percent": 43.3,
    "wire_pairing_preserved": true,
    "system_user_unchanged": true,
    "recent_window_unchanged": true
  },
  {
    "variant": "mask_5_search_top5",
    "cumulative_request_bytes": 657727,
    "saved_percent": 46,
    "last_request_bytes": 52085,
    "last_saved_percent": 51.3,
    "wire_pairing_preserved": true,
    "system_user_unchanged": true,
    "recent_window_unchanged": true
  }
]

Алгоритм dedup: JSON parse scoped working agreement; первый exact общий context сохраняется целиком; subsequent identical context заменяется context_ref, каждой scoped rule/типу остаётся исходный текст. Algorithm masking: только завершённые read-only observations старше 10 или 5 rounds, с сохранением tool_call_id, имени/status/query/path и ссылки на original model_request observation; свежие результаты/известные failures не удаляются. Variant top5 ограничивает recorded semantic hit list, явно указывая, сколько показано и где весь observation. Одной записи raw journal недостаёт; rehydration для неё требует сохранённого model observation, не сегодняшнего default-branch fetch.

Проверено на этих request артефактах: число/order messages, tool-call/result IDs и assistant calls не меняются; system/user content неизменны; newest window не меняется в masking-only variants. Baseline regression размер реального контекста сохранён. Дополнительный summary model не вызывался; LLM summarization и LLMLingua не объявляются протестированными.

Размеры: dedup -20.4% cumulative bytes; dedup+last10 masking -27.1%; dedup+last5 -38.3%; last5+search top5 -46.0% (последний request -51.3%). На этом неуспешном transcript это только volume potential; model solve-rate/retention/evidence quality, реальные token savings и billing не проверены. Нельзя экстраполировать результат на все задачи.

## Принятый порядок D5

1. Метрики всех частей final request с cached/uncached/unknown учётом; два контрольных счётчика per-request context и cumulative usage.
2. Tools: существующий exact code search в role allowlists, range/symbol read с immutable ref, path/lines/total/truncated/continuation metadata, defaults top5 с expansion, bounded formatter до сериализации; full output хранится отдельно. Схема результата/enum/bounds не теряются ради краткости. Одинаковое agreement context один раз, rules всех scopes сохраняются.
3. Observation masking с восстановимыми pointers, защищёнными rules/current task/pins/pending writes/evidence/latest errors. Window и бюджет выбираются по benchmark, не механически M=5 по одному плохому Run.
4. Структурированная durable рабочая память goal/constraints/decisions/current-plan/files+SHAs/checks/open-errors/pending-actions/next. Model summary как отдельный budgeted checkpoint при превышении границы, не каждый turn. Сводка не является evidence; исходные записи восстанавливаются.
5. Парные реальные проходы для coding/explore/propose/advisor с changed tools отдельно от masking/summary, replay/restart и hot-source retention; измерить completion/grounding/retention, число tool calls/rounds, latency, actual input/cache/output/summary tokens и цену. Stable-prefix provider cache — отдельная оптимизация оплаты, не сжатие окна.

Обязателен отдельный tool quality срез перед выбором D5 defaults. В выборку добавить успешные, неуспешные и длинные coding/propose/review traces и held-out задачи; на одном failed Propose production default не выбирать.

D1–D6 приняты; конкретные D5 budget/window defaults выбираются по будущему quality benchmark. Уточнения подготовлены как amendment к исходному draft, а не независимая постановка. Runtime изменений в этом исследовании нет.

## Дополнение пользователя: code execution вместо множества tool turns

На master eb2e9c212da06a54de335581792810104816e1fa runtime-managed-agent-worker в Dockerfile устанавливает Node.js/npm/Playwright, но явно Python не устанавливает. Из наличия пакетов/исходника нельзя заключать, какие binaries доступны в текущем загруженном image. Coding использует ограниченный MCP allowlist; возможности local evidence commands не равны общему code-execution facade для explore/propose.

[Anthropic code execution with MCP](https://www.anthropic.com/engineering/code-execution-with-mcp) описывает программные циклы, on-demand schemas и фильтрацию intermediate results до модельного контекста. [Cloudflare Code Mode](https://developers.cloudflare.com/agents/tools/codemode/mcp/) показывает выполнение программы через runtime с MCP authorization/approval границей. Источники поддерживают направление, но их проценты не являются нашим benchmark.

Варианты: (A) только Python в образе — дешёвая оснастка, без callable tool модель ничего не получает; (B) typed read-only batch/transform tools — меньше runtime сложности, меньше свободы программ; (C) sandbox code tool с run-scoped MCP facade — гибкие циклы/joins/filters, но нужны execution IDs, timeout/memory/output caps, cancellation, изоляция workspace/credentials и аудит каждого внутреннего MCP call. Python против имеющегося JS выбирается по реальному prototype/benchmark, не по названию языка. Write loops требуют partial-progress evidence и reconcile неизвестных результатов, без автоматического повторения всех шагов.

Рекомендация для следующего отдельного design решения: (C), сначала read-only prototype; сравнить с (B). Это открытый исследуемый пункт пользователя после принятия D1–D6, без права внедрять новый interpreter контракт в текущий narrow bug fix.
