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
