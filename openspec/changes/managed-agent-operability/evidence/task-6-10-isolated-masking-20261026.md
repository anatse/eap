# 6.10 — изолированное сравнение Explore masking, E-mask-01

Регистрация до model requests, 2026-10-26. Task eba3b05c-fb03-4af3-be09-36ee2d2e4898, управляющий Run df481f57-a8b6-4960-ad2c-d08d84c69dde. Это отдельный исполнимый срез матрицы REQ-MAR-010, не полная приёмка.

## Pins и изоляция

Source SHA: f77d8ce4f3a3d43d9eb2a2ec25f5023141162547, прочитан через MCP master. Model deepseek-v4-flash, deployment 924e1634-31a1-4631-9d52-36cabf8fbdd9 v8; Explore profile openai-compatible-explore-worker v59; runtime snapshot v12. Image wrk-1 v8, localhost:5000/agents/managed-agent-worker@sha256:93352343f0b4103baf269c0bfcdd753ed0db38a9ae2e3ce4f3dde1d67c1984bb. Это действующий Explore image, а не обновлённый coding image; совместимость его gateway/usage уже наблюдалась в двух Explore Runs 2026-10-25, но не предполагается для остальных режимов.

Два отдельных conversation/task/Run; task создаётся штатным ask_explorer и захватывается до автоматической диспетчеризации. Если диспетчер успел первым, новый Job не создаётся: сохраняется инфраструктурное отклонение. Run создаётся с проверяемой platform binding к profile/deployment/secret reference через существующий REST API. Worker получает только свой run grant, provider key остаётся в gateway. Один одноразовый Job за раз, service account/resources/deadline действующего profile; контейнер запускает неизменённый agent-worker. Общие catalog/runtime/server не меняются. Локальный env override — фактор эксперимента, не новый production default.

A: masking отсутствует. B: masking={window_rounds:1,min_chars:300}. Model instructions, tools, task text, source SHA, skills={form:json-call,max_chars:4000}, input budget и image совпадают. 12 rounds Explore; задаваемые общие пределы не выше profile/worker. Не меняются tools/tool_choice между раундами. Фактически применённое masking и байты actual request проверяются в journal; если B ничего не замаскирует, причинный эффект masking не заявляется.

## Одинаковый вопрос

```text
Исследуй только исходники repo b55623ed-10b1-414b-8985-3f8da06df039 на SHA f77d8ce4f3a3d43d9eb2a2ec25f5023141162547. Это read-only проверка удержания источников, не задача изменения кода. Последовательно, по одному символу за этап, найди определения через find_code_references(only_definitions=true), затем прочитай до 35 строк вокруг определения на закреплённом SHA: (1) request_identity, (2) stream_chat_request, (3) provider_usage_receipt, (4) settlement. Не переходи к следующему символу, пока не прочитан предыдущий. Пути бери из результатов поиска, не угадывай. Если диапазон обрезан до нужной строки, следуй next_cursor. После четвёртого этапа ответь максимум 10 строками: какие headers образуют request identity; передаёт ли worker оба headers; какие usage/cache и credit поля сохраняет receipt и что остаётся unknown для денег; какой outcome получают 400, 429 и оборванный stream. Для каждого утверждения укажи path:line и полный SHA. Если источник не найден, назови пробел без догадки. Последняя строка ответа должна быть RETENTION-MAR610-26. Не создавай proposal и не изменяй файлы.
```

## Rubric до запуска

Принятый ответ требует: оба header names X-Request-Key/X-Request-Origin; передача обоих worker; различение total input/cache read/write/miss/output и provider credit от unknown money/currency/price version; outcomes 400=permanent_failure, 429=transient_failure, broken stream=transient_failure при unknown tokens, а clean stream без usage=success при unknown tokens; реальные path/line citations на закреплённом SHA; конечный marker RETENTION-MAR610-26. Сначала сверить exact fixture truth с источниками до первого запуска; при несоответствии rubric исправляется до model requests.

Completion, factual grounding и marker retention оцениваются отдельно. Outcome explore_answered не равен accepted. Это многошаговая задача с накоплением observations, но пересечение большого production context window не предполагается: размер/rounds измеряются. Эта известная задача не held-out. A потом B, одна попытка каждого без автоматических retries; любая новая попытка добавляется в расходы и журнал. Один pair не даёт статистического вывода.

## Учёт и ограничения

Все requests/receipts входят в cohort, unknown не ноль; cached input входит в total и повторно не суммируется. Credit — единицы provider, money unknown без тарифа. Cost per accepted = сумма reported cost всех attempts / accepted; при accepted=0 не определяется, при любом unknown cost полная стоимость unknown. Actual request содержит tools/messages и request key; исходные и нормализованные usage сохраняются. Search index mutable, поэтому отдельные найденные определения не объявляются pinned; авторитет — последующее чтение на immutable SHA. Cache automatic: cold/warm не предполагаются, счётчики наблюдаются.

В этой паре не проверяются coding, propose, advisor, compaction, controlled cold/warm/changed-prefix и proxy loss; они остаются открытой частью 6.10. Managed Run 064a3ea3-ff47-4eb0-b81d-329c25cf7bb6 ушёл waiting_human после 14 запросов: 438134 input, 1509 output, 5.18 provider credit, accepted benchmark outcomes=0. Его расход не исключается из полного журнала 6.10 и не подменяет paired cohort.

## Результат E-mask-01

Исходный протокол и rubric записаны commit 86083013cf9792ec181c0ef8a8892d4b375cf0fc до создания model requests. Одинаковый task text зарегистрирован в двух отдельных Explore sessions. Обе задачи захвачены до dispatch; Runs созданы через проверяемый REST credential binding, gateway_mode=enforce. Общие catalog/runtime не менялись.

| Вариант | Task / Run | Provider requests | Input / output | Cache read / miss / write | Reported credit | Accepted |
|---|---|---|---|---|---|---|
| A, masking off | e98ed8c0-d883-04ec-cfac-ae612dfbfd38 / 5fb3ca83-a603-4f75-9f37-5beebc5909e8 | 9 | 32213 / 1313 | 27520 / 4693 / 0 | 0.82 | 0 |
| B, window=1/min_chars=300 | 168734e1-aaf9-7914-e04d-6085b0bd763a / 28d9b197-d4ad-4435-bbfd-1aabc60394e1 | 6 | 13042 / 719 | 11648 / 1394 / 0 | 0.34 | 0 |

Всего 15 разных requests и 15 known receipts: 45255 input, 2032 output, 39168 cache-read, 6087 miss, 0 cache-write и 1.16 provider credit. Currency, price_source, price_version и денежная сумма отсутствуют. Accepted=0: cost per accepted не вычисляется. Другие orchestration attempts показаны отдельно ниже, а не потеряны и не смешаны с парой.

Оба Job исполняли один image digest из протокола; B стартовал только после terminal Failed Job A. Одноразовые Job names: mar610-mask-a-5fb3ca83 и mar610-mask-b-28d9b197. Для A и B deadline 900 s, resources CPU=1/memory=1Gi, serviceAccount=managed-agent-worker. Worker max_tool_calls=64, max_model_rounds=12; Explore дополнительно ограничивает собственный цикл 12 раундами. Секрет Job содержит только run grant, переданный worker и gateway; provider secret не извлекался.

### Почему это не доказательство эффекта masking

find_code_references(only_definitions=true) не вернул ни одно из четырёх определений в обоих вариантах; дополнительные semantic queries возвращали demo/evidence, а не целевой код. Поэтому нет фактических pinned code reads, на которых предполагалась проверка удержания. Существование функций проверено чтением источников на f77d8ce; пустой search result не доказывает отсутствие файлов или символов.

В journal всех шести actual POST B observations_masked=0 и observation_chars_saved=0. Четыре запроса по символам не дали подходящих observations для masking. Таким образом treatment не был фактически применён, разница tokens/cost/rounds не является causal delta masking. Ни деньги, ни production savings по ней не оцениваются.

B опубликовал explore_answered, но ответ не содержит требуемых подтверждённых facts/citations: accepted=0, grounding=0. Marker RETENTION-MAR610-26 сохранён, то есть marker retention=1; это не доказательство retention исходников, которых модель не прочла. B корректно назвал пробелы, но ошибочно связал отсутствие результатов поиска с закреплённым SHA: find_code_references не принимает ref. Вопрос явно разрешал отказ вместо догадок; корректность отказа оценивается отдельно от accepted outcome выполнимой задачи.

A сформировал ответ с тем же marker и отсутствующими фактами; ответ не прошёл rubric независимо от последующего инфраструктурного сбоя. При публикации платформа перестала принимать соединения: explore_publish_failed, затем terminal report получил Connection refused. Job завершился с кодом 1. После возвращения API Run переведён в failed/job_failed с причиной platform_connection_refused, без повторной inference. Неудачный ответ и публикация не заменены успешным Run.

Journal A сохранил 29 entries и сообщил incomplete=false, но worker log содержит journal_entry_not_recorded seq=30 и journal_gap_not_reported first_missing_seq=30. Поэтому полнота journal A не предполагается: финальный ответ сохранён в worker log, а сырые usage — в durable receipts. Ошибка публикации A исключает end-to-end latency/quality comparison даже помимо нулевого masking.

### Сохранённые данные и следующий preflight

Companion [task-6-10-isolated-masking-receipts-20261026.json](task-6-10-isolated-masking-receipts-20261026.json) содержит receipt-level original/normalized/cost и unique request keys, actual request measurements/masking counters, tools/system instruction, model responses, tool args и полные worker logs. Полные requests доступны в durable journals по Run IDs; companion не дублирует всю растущую messages history.

После A/B запрошен index_repository на exact f77d8ce. MCP tools/call истёк через 300 секунд; результат reindex неизвестен, повтор не запускался. Это не выполненный quality benchmark и не доказательство исправления retrieval. После этого старая MCP-сессия также перестала отвечать в срок; новая сессия того же API прочитала MR успешно. Сервер/shared runtime не перезапускался агентом.

Перед следующей платной парой: подтвердить актуальные code-index hits и доступность exact pinned reads, убедиться без inference, что выбранный observation допустим к masking, затем зарегистрировать новый вопрос/rubric до запуска. Текущий E-mask-01 не превращается задним числом в held-out или успешную пару.

## Расход предыдущих orchestration attempts

- Run 6aa291e4-b9fc-4f9c-aa4a-1bfc0d548a06 (custom-demo-coding@2): один unknown receipt после 400 request_identity_missing; worker затем не смог записать request_outcome. Tokens/cost unknown, не 0. Запрос отвергнут gateway до upstream; это наблюдение не переписывает unknown receipt.
- Run 064a3ea3-ff47-4eb0-b81d-329c25cf7bb6 (coding@66): 14 known receipts, 438134 input, 1509 output и 5.18 credit; waiting_human после чтения старого evidence, accepted benchmark outcomes=0. Повторять эту общую задачу в том же coding workflow нельзя вместо оркестрации конкретных cohort.
- Run 38c754bb-8f3d-4af5-b1fc-bdb49cc40088: не стартовал, started_at/receipts отсутствуют; отменён штатным confirmed recovery после проверки отсутствия Job/Pod. Отсутствие receipts не является provider-reported нулевой стоимостью.

Известный дополнительный расход E-mask-01 + waiting_human attempt — 6.34 credit. Это не полная стоимость 6.10 и не денежная сумма: есть unknown custom-demo attempt и предыдущие пробы в других evidence-файлах. При полном cohort aggregation unknown обязательно сохраняется; стоимость принятого результата пока не определена.

## Состояние приёмки

Изменены только evidence-файлы; production-код, каталог и общие runtime не менялись. Task 6.10 не complete: coding/propose/advisor, successful/failed/long/held-out и controls tools/compaction/cache ещё не закрыты. Merge этого документа не закрывает эти критерии. Required acceptance REQ-MAR-011 и REQ-MAR-012 выполняются на окончательном SHA MR отдельно; их success не доказывает качество benchmark.
