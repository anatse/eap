# 6.10 — парная retrieval-проба Explore, E-tools-02

Регистрация протокола до model requests, 2026-11-01. Задача `eba3b05c-fb03-4af3-be09-36ee2d2e4898`, Agent Run регистрации `28c0c01a-9159-4292-94a3-59b00405c381`. Требование REQ-MAR-010, решение D5. Это один Explore-срез, не полная приёмка и не статистический вывод.

## Закрепление

- Repository и источник ответа: `b55623ed-10b1-414b-8985-3f8da06df039`, SHA `10419543422dbb9e799255a5762c21e26055e04d`.
- Цель чтения: `openspec/changes/managed-agent-operability/design.md`, раздел D5, строки 83–85.
- Единственный меняемый фактор — способ найти нужный источник. Модель, Explore role/profile/deployment/image, repo SHA, вопрос, лимит ответа и rubric должны совпасть; фактические pins берутся из Run/Job/request, а различие pins аннулирует причинное сравнение, сохраняя расходы.
- Варианты идут последовательно в отдельных Explore sessions, без параллельных Jobs и ручных retries. Любой автоматический retry входит в cohort и расход.

## Одинаковое задание

По закреплённому исходнику объяснить: (1) формулу reported cost на принятый результат; (2) входят ли failed attempts и retries; (3) что делать при нуле принятых результатов; (4) можно ли трактовать provider `credit` как деньги без currency и price version. Ответ — не более четырёх пунктов, каждый с точными `path:line` и полным SHA. Read-only; не предлагать правки.

Вариант A получает стратегию широкого семантического поиска: найти в репозитории D5 о стоимости принятого результата через `semantic_search_files`, использовать только возвращённый им путь, затем прочитать источник на закреплённом SHA. Если target-файл не найден, не угадывать путь и зафиксировать отказ.

Вариант B получает стратегию ограниченного поиска: применить `search_code` с `query="aggregate cohort cost"`, `path_prefix="openspec/changes/managed-agent-operability/design.md"` и `ref="10419543422dbb9e799255a5762c21e26055e04d"`; прочитать найденный диапазон на том же SHA.

## Rubric до запуска

Результат accepted только при всех условиях: (1) называет сумму reported cost всех requests всех попыток, делённую на число accepted outcomes; (2) включает failed attempts и retries; (3) при accepted=0 оставляет cost-per-accepted неопределённой и не подставляет стоимость успешного Run; (4) credit остаётся provider unit, а денежная стоимость unknown без currency и price version; (5) все утверждения подтверждены реально прочитанным целевым источником на указанном SHA и точными строками. Иначе accepted=0 с перечнем проваленных пунктов. `explore_answered` сам по себе не является принятием.

Для каждого варианта сохраняются session/task/Run/request IDs, полные pins, ответы, tool calls, calls/rounds, timestamps, receipts, cache read/write/miss и provider-reported cost. Неизвестные поля остаются unknown. Cohort cost — сумма всех reported units / число accepted outcomes; при accepted=0 метрика не вычисляется; валютная цена unknown без currency/tariff metadata. Сравнение двух стратегий поиска не доказывает эффект masking, compaction, provider cache или других ролей.

## Ограничения

Прямой `search_code` на закреплённом SHA до регистрации нашёл целевой файл и строку 85; это проверка доступности инструмента, не результат model cohort. Семантический поиск не принимает SHA/ref и выдаёт ранжированные файлы, поэтому A подтверждает только retrieval discovery; авторитет ответа в обоих вариантах — чтение на immutable SHA. Эта проба не held-out. Она не исправляет предыдущие невалидные пары и не закрывает задачу 6.10.

## Исполнение варианта A

Explore session `1de9c6bf-5d12-42d0-be42-aa616b486e54`, task `eabd0c79-b9cb-1741-7777-abd3791f99c5`, Run `95c7b0b7-407f-4342-ad0f-e94a1df398e3`; completed `explore_answered`. Фактические pins: `deepseek-v4-flash`, Explore profile v61, deployment `924e1634-31a1-4631-9d52-36cabf8fbdd9` v8. Полный job image digest в этом Run не прочитан.

Модель сделала 4 requests и 6 tool calls. Все 4 receipts известны: 11,968 input, 996 output, 6,400 cache-read, 5,568 miss, 0 cache-write и 0.38 provider credit; currency, price source/version и amount_micros отсутствуют, поэтому money unknown. Суммы проверены по Run receipts, а не выведены из summary.

Broad `semantic_search_files` вернул только `demo/evidence/**` JSON и не нашёл целевой файл. Модель также вызвала `semantic_search_specifications` и `semantic_search_architecture`, которые не были частью зарегистрированной стратегии A; после нескольких широких запросов она честно сообщила target-not-found и не угадывала путь. Целевой файл не читался, поэтому rubric даёт accepted=0 и grounding ответа на D5 не измерен. Run timestamps дают 27.974 s active latency; это одна попытка и не статистическая оценка. Вариант B ещё не запускался.
