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
