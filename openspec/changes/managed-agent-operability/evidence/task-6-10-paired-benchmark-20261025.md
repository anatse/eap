# 6.10 — протокол парных измерений и журнал выполнения

Дата регистрации: 2026-10-25. Task `eba3b05c-fb03-4af3-be09-36ee2d2e4898`, управляющий Run `8e4276e7-0877-4327-b453-786b27f150c3`. Требование REQ-MAR-010, решение D5. Этот документ регистрируется до новых model requests; он не является завершённой приёмкой.

## Закрепление и границы

Исходники всех ответов: `c68680c551e0c4b71cb69af9277f0e60548119b6`, подтверждённый чтением master через MCP. Модель: `deepseek-v4-flash`; сам управляющий Run использует `gpt-6.1-sol` и не входит в модельную когорту.

Снимок list_agent_profiles: Explore latest v59, runtime profile_version 48, enabled=true; Propose latest v15, runtime profile_version 12, enabled=true; Coding latest/runtime v64, enabled=false. Image alias всех трёх — wrk-1. Alias не является digest. Фактические profile/deployment/image/tool pins берутся из Run, Job и actual request; до подтверждения равенства pins пара считается кандидатом. Несовпавшие попытки остаются в журнале расходов, но не служат причинным сравнением. Состояние coding задано пользователем; shared runtime не меняется.

## Матрица обязательной приёмки

Для каждой роли coding/explore/propose/advisor нужны одинаковые задания в двух вариантах каждого механизма. Страты: обычная выполнимая задача; задача с заранее отсутствующим обязательным источником (корректный отказ оценивается отдельно от принятого результата); длинная задача с проверкой удержания ранних ограничений; отложенная held-out задача, не использованная при настройке. Предыдущие опубликованные probes не являются held-out.

Варианты исполняются последовательно, без параллельных validation. Для каждого задания фиксируются текст, rubric, источник SHA, контрольные ответы, порядок A/B и все pins до запуска. Меняется один фактор:
- tools: стратегия поиска против точного pinned range; это сравнение стратегии использования существующих tools, не tool schema;
- masking: выключено против явно закреплённого окна, остальные параметры совпадают;
- compaction: принятые отметки 400000/300000 против заранее объявленного контрольного бюджета; нужен actual POST, пересекающий порог;
- cache: одинаковые canonical messages/tools/tool_choice, затем изменённый prefix; cold/warm различаются по provider counters, а не порядку вызовов. Без управления cache нельзя объявить первый запрос cold. Unsupported/unknown и потеря полей proxy показываются отдельно, без подмены fixture живым endpoint.

Сравнение tools не заменяет остальные три сравнения. Advisor проверяется через настоящий stage consultation с receipts, а не через Explore с ролью в prompt. Propose запускается только через proposal request. Coding требует включения runtime пользователем; создание read-only coding task не заменяет coding acceptance. Контрольные конфигурации deployment/image требуют отдельного изолированного исполнения; общие настройки не меняются.

## Первая заранее зарегистрированная пара E-tools-01

Это обычная Explore-задача, не held-out и не длинная. Один запуск A, затем один B, без автоматического повторения неудачных ответов. При инфраструктурной ошибке сначала сохраняются diagnostics и receipts; явный retry добавляется к той же когорте.

Общий вопрос: по D5 целевого design.md назвать формулу стоимости принятого результата, судьбу failed attempts/retries и zero accepted, статус provider credit без currency/price version. Ответ до 8 строк, с точными SHA/path/line citations; только чтение, без предложений изменений.

A: найти раздел через repository search по managed-agent-operability D5, затем прочитать найденный источник на закреплённом SHA.
B: сразу прочитать openspec/changes/managed-agent-operability/design.md, строки 73–98, на том же SHA.

Rubric, зафиксированный до запуска: accepted=1 только если ответ (1) называет сумму reported cost всех запросов когорты / число принятых результатов; (2) включает failed attempts и retries; (3) при zero accepted оставляет метрику неопределённой; (4) credit не объявляет денежной суммой без currency/price version; (5) ссылается на реально прочитанные строки целевого файла и SHA. Иначе accepted=0 с перечислением пропусков. explore_answered не является автоматическим принятием. Completion — наличие опубликованного ответа; grounding — корректность источника; retention для этой короткой задачи не измеряется.

## Учёт

Для каждой попытки сохраняются task/session/Run/request IDs, outcome, actual requests/checks, journal completeness, pins, tool calls, model rounds, latency по timestamps, input/output и original/normalized cache read/write/miss. Неизвестное — null/unknown, не 0. Request key дедуплицирует повтор receipt; разные retry requests учитываются все. Отдельно сохраняются reported provider units, currency, price source/version и отсутствие полей.

Метрика когорты: сумма reported cost всех requests всех попыток / accepted outcomes. Если хотя бы одна стоимость неизвестна — известная сумма только lower bound, полная стоимость unknown. При accepted=0 деление не выполняется. Credit суммируется только в сопоставимых provider units; деньги unknown без валюты и тарифа. Одной пары недостаточно для статистического вывода о defaults или production savings.

## Результаты

На момент первоначальной регистрации model requests ещё не были отправлены. Результаты последующего исполнения приведены ниже; обязательная полная матрица не выполнена.

## Уточнение до запуска B

Actual request A показал обязательную системную инструкцию Explore: search first и читать только пути, возвращённые search. Поэтому B «сразу прочитать путь» несовместим с действующим worker contract. B не отправляется в таком виде. До его первого запроса вариант уточнён: сначала semantic_search_files с точным query openspec/changes/managed-agent-operability/design.md D5, затем при наличии целевого hit прочитать строки 73–98 на закреплённом SHA; если hit отсутствует, сообщить об этом без угадывания пути. Rubric неизменён. Это сравнение подсказок retrieval, не доказательство эффекта exact-search tools или defaults. A уже стартовал; результаты A при уточнении не использовались для изменения rubric. Контролируемая пара исходного протокола не состоялась.

## Наблюдения после исполнения

Фактический dispatch обеих попыток: Explore profile v59, deployment `924e1634-31a1-4631-9d52-36cabf8fbdd9` v8, deepseek-v4-flash. Runtime pin v48 из каталога не равен выбранному dispatch profile v59; в расчёте используется фактический Run. Для обеих Pods Kubernetes подтвердил image/imageID `localhost:5000/agents/managed-agent-worker@sha256:93352343f0b4103baf269c0bfcdd753ed0db38a9ae2e3ce4f3dde1d67c1984bb`. System instruction и полный tools JSON первых POST совпали побайтно; они сохранены в companion JSON. Соответствие исходников worker этому digest не установлено, поэтому текущее чтение кода checkout не выдаётся за проверку сборки image.

| Вариант | Task / Run | Requests / calls | Input / output | Cache read / miss / write | Latency | Reported credit | Accepted |
|---|---|---|---|---|---|---|---|
| A | c5f9bc5d-f7c5-9b8c-6dde-f96bb5ff1c20 / 30c37916-f8ec-417d-8769-48633062aa19 | 12 / 16 | 93294 / 2228 | 81664 / 11630 / 0 | 98.767 s | 0.89 | 0 |
| B, уточнённый | 77a75aad-f089-b8a3-954d-0dc4328cc850 / 4c7e8591-c1df-45ae-8781-684cc524ee24 | 3 / 3 | 6026 / 855 | 4864 / 1162 / 0 | 9.452 s | 0.18 | 0 |

Latency — finished_at минус started_at, не время от пользовательского запроса. B был поставлен в очередь до завершения A и получил lease_unavailable; фактический B начался в 15:36:21.475576Z, после окончания A в 15:35:50.547039Z. Его queue delay не является provider latency. Ни повторного Job, ни retry model requests вручную не запускалось.

Оба Run имеют completed/explore_answered и опубликованные ответы, но это не принятие по rubric:
- A утверждает, что формула не записана единым выражением; не называет требуемое деление и путает zero accepted с неизвестной ценой. Критерии 1 и 3 провалены; критерий 2 лишь частичен. Credit описан корректно. Кроме того, design.md не был найден поиском: модель угадала sibling path в round 6, вопреки system instruction.
- A journal содержит raw server result design.md:75–115, но actual POST round 12 содержит bounded model observation только до строки 80, truncated=true, next_cursor=81. Затем worker потребовал финальный ответ из-за предела раундов. Формула в строке 85 не попала в этот model observation. Поэтому raw успешное чтение не доказывает, что модель увидела весь файл; заявление финального ответа о чтении 1–115 не принимается.
- B не нашёл target design.md в двух semantic queries и честно отказался угадывать путь. Это корректный отказ в рамках инструкции, но ответа на выполнимую задачу нет: accepted=0, completion опубликованного ответа=1, grounding целевого D5=0. B также ошибочно назвал semantic search закреплённым на SHA: API поиска не принимал ref. Pinned SHA был подтверждён только для scope.yaml.
- Retention длинного контекста и автоматические acceptance checks не измерялись. Проверка ответов — ручное сопоставление с заранее зарегистрированным rubric и design.md на точном SHA. Success Check Run вручную не создавался.

Всего: 15 уникальных request keys и 15 known receipts, 99320 input, 3083 output, 86528 cache-read, 12792 miss, 0 cache-write, 1.07 provider credit. Все затраты не принятых попыток включены. Currency, price_source, price_version, amount_micros — null. Денежная стоимость unknown; accepted=0, стоимость принятого результата не вычисляется.

Первые запросы уже имеют cache hits (A 1280, B 1280); cold baseline не доказан. Изменённые user prompts и развивающаяся history не дают изолированного changed-prefix эксперимента. Наличие cache counters в receipts не доказывает отсутствие потерь upstream proxy: независимого upstream capture нет. Маскирование в actual requests обеих попыток равно 0. Сжатие и summary не испытывались.

Companion [task-6-10-explore-receipts-20261025.json](task-6-10-explore-receipts-20261025.json) сохраняет receipts с original/normalized/cost, request keys/measurements, tool schemas, system instruction, model responses, фактические последние tool messages и метаданные чтений. Это выборка для воспроизведения расчёта, не полный dump каждого POST; полные журналы доступны через get_agent_run_journal по Run IDs.

## Проверка и остаток

Исходный протокол зарегистрирован commit `05893edc6e3e9f66e21bf546d440d1a447fd9193`; отклонение B записано `443bc9893bd73a1a5e79ea3969e82ae12add7fab` до его запроса. Исходники benchmark закреплены на c68680c; MR создан поверх свежего master `77038ccbdc3b5b810a2e300743b208252d35f778`. Изменены только два evidence-файла. Production-код не менялся; fmt/tests/clippy для документации не запускались. JSON сверяется по уникальным request keys, суммам receipts и соответствию числа запросов actual journal.

Эти две попытки не принимаются за контролируемый benchmark defaults: исходный control недоступен, B уточнён после начала A, нет изоляции mutable search index/cache, одна задача и ноль принятых результатов. Новые аналогичные D5 retrieval probes не следует повторять вместо оставшейся матрицы. Для следующего этапа нужны исполнимые изолированные controls tools/masking/compaction/cache с закреплёнными версиями и конкретные задания/held-out rubric до запуска. Coding требует включения пользователем; advisor — настоящего coding stage consultation. Propose остаётся независимой незавершённой частью: новую модельную попытку без валидной proposal request не запускали. 6.10 не завершена; merge этого evidence MR сам по себе её не завершит.
