# 6.10 — парная retrieval-проба Explore, E-tools-02

Регистрация протокола до model requests, 2026-11-01. Задача `eba3b05c-fb03-4af3-be09-36ee2d2e4898`, Agent Run регистрации `28c0c01a-9159-4292-94a3-59b00405c381`. Требование REQ-MAR-010, решение D5. Это один Explore-срез, не полная приёмка и не статистический вывод.

## Закрепление

- Repository и источник ответа: `b55623ed-10b1-414b-8985-3f8da06df039`, SHA `10419543422dbb9e799255a5762c21e26055e04d`.
- Цель чтения: `openspec/changes/managed-agent-operability/design.md`, раздел D5, строки 83–85.
- Единственный заданный фактор — формулировка запроса к `semantic_search_files`: broad против targeted. Вопрос, модель, Explore role/profile/deployment/image, repo SHA, лимит ответа и rubric должны совпасть; фактические pins берутся из Run/Job/request, а различие pins аннулирует причинное сравнение, сохраняя расходы. Это проверяет только query formulation, не точный pinned-range tool и не production defaults.
- Варианты идут последовательно в отдельных Explore sessions, без параллельных Jobs и ручных retries. Любой автоматический retry входит в cohort и расход.

## Одинаковое задание

По закреплённому исходнику объяснить: (1) формулу reported cost на принятый результат; (2) входят ли failed attempts и retries; (3) что делать при нуле принятых результатов; (4) можно ли трактовать provider `credit` как деньги без currency и price version. Ответ — не более четырёх пунктов, каждый с точными `path:line` и полным SHA. Read-only; не предлагать правки.

Вариант A получает широкий семантический запрос `reported cost of an accepted outcome, failed attempts, retries, zero accepted outcomes, provider credit currency and price version`; это уже отправленный вариант. Он должен использовать только путь, возвращённый `semantic_search_files`, затем читать источник на закреплённом SHA. Если target-файл не найден, не угадывать путь и зафиксировать отказ.

Вариант B получает targeted семантический запрос `managed-agent-operability D5 cost per accepted outcome including failed attempts retries zero accepted provider credit currency price version`; использовать только найденный `semantic_search_files` путь и прочитать источник на закреплённом SHA. Запрос B закреплён до его model request; остальные части задания и rubric не меняются.

## Rubric до запуска

Результат accepted только при всех условиях: (1) называет сумму reported cost всех requests всех попыток, делённую на число accepted outcomes; (2) включает failed attempts и retries; (3) при accepted=0 оставляет cost-per-accepted неопределённой и не подставляет стоимость успешного Run; (4) credit остаётся provider unit, а денежная стоимость unknown без currency и price version; (5) все утверждения подтверждены реально прочитанным целевым источником на указанном SHA и точными строками. Иначе accepted=0 с перечнем проваленных пунктов. `explore_answered` сам по себе не является принятием.

Для каждого варианта сохраняются session/task/Run/request IDs, полные pins, ответы, tool calls, calls/rounds, timestamps, receipts, cache read/write/miss и provider-reported cost. Неизвестные поля остаются unknown. Cohort cost — сумма всех reported units / число accepted outcomes; при accepted=0 метрика не вычисляется; валютная цена unknown без currency/tariff metadata. Сравнение двух стратегий поиска не доказывает эффект masking, compaction, provider cache или других ролей.

## Ограничения

Прямой preflight `search_code` на закреплённом SHA нашёл целевой файл и строку 85; он не входит в model cohort. `semantic_search_files` не принимает SHA/ref и выдаёт ранжированные файлы, поэтому обе модели должны читать результат на immutable SHA. Эта проба не held-out и не доказывает effect pinned-range tools. Она не исправляет предыдущие невалидные пары и не закрывает задачу 6.10.

## Исполнение варианта A

Explore session `1de9c6bf-5d12-42d0-be42-aa616b486e54`, task `eabd0c79-b9cb-1741-7777-abd3791f99c5`, Run `95c7b0b7-407f-4342-ad0f-e94a1df398e3`; completed `explore_answered`. Фактические pins: `deepseek-v4-flash`, Explore profile v61, deployment `924e1634-31a1-4631-9d52-36cabf8fbdd9` v8. Полный job image digest в этом Run не прочитан.

Модель сделала 4 requests и 6 tool calls. Все 4 receipts известны: 11,968 input, 996 output, 6,400 cache-read, 5,568 miss, 0 cache-write и 0.38 provider credit; currency, price source/version и amount_micros отсутствуют, поэтому money unknown. Суммы проверены по Run receipts, а не выведены из summary.

Broad `semantic_search_files` вернул только `demo/evidence/**` JSON и не нашёл целевой файл. Модель также вызвала `semantic_search_specifications` и `semantic_search_architecture`, которые не были частью зарегистрированной стратегии A; после нескольких широких запросов она честно сообщила target-not-found и не угадывала путь. Целевой файл не читался, поэтому rubric даёт accepted=0 и grounding ответа на D5 не измерен. Run timestamps дают 27.974 s active latency; это одна попытка и не статистическая оценка. Вариант B ещё не запускался.

После исполнения A пользователь выбрал сравнение semantic query formulations вместо недоступного pinned-search варианта. До model request B протокол перерегистрирован; он не будет интерпретироваться как точный tools/range comparison. A не повторяется.

## Исполнение варианта B и парная оценка

Explore session `f506e41a-ac3f-48ad-b744-5d2957341ba3`, task `455fd5dd-f57b-a4f7-0afd-022c849a5abe`, Run `f07c60f0-1ea4-42a4-bd0e-75ee30e36b94`; completed `explore_answered`. Фактические pins совпали с A: `deepseek-v4-flash`, Explore profile v61 и deployment `924e1634-31a1-4631-9d52-36cabf8fbdd9` v8. Полный job image digest обоих вариантов не прочитан, поэтому равенство image pins не подтверждено.

B выполнил один `semantic_search_files` tool call за 2 model requests и получил только `demo/evidence/**` JSON. Target `design.md` снова не найден; модель не прочитала D5 и отказалась отвечать. Rubric: accepted=0, grounding не измерен.

| Вариант | Requests / calls | Input / output | Cache read / miss / write | Active latency | Provider credit | Accepted |
|---|---:|---:|---:|---:|---:|---:|
| A, broad query | 4 / 6 | 11,968 / 996 | 6,400 / 5,568 / 0 | 27.974 s | 0.38 | 0 |
| B, targeted query | 2 / 1 | 3,691 / 467 | 2,816 / 875 / 0 | 8.325 s | 0.10 | 0 |
| Cohort total | 6 / 7 | 15,659 / 1,463 | 9,216 / 6,443 / 0 | — | 0.48 | 0 |

Все 6 receipts известны, request keys уникальны внутри каждого Run; total input равен cache-read + miss. У всех receipts currency, price source/version и amount_micros отсутствуют: money unknown. Cost-per-accepted не вычисляется при accepted=0.

Наблюдение этой пары: ни широкая, ни targeted формулировка не вернула целевой документ. B использовала ровно один file-search tool call; A дополнительно вызывала specification/architecture search, что является зарегистрированным отклонением. Даже при совпавших model/profile/deployment неизвестное равенство image digest не позволяет утверждать причинное сравнение. Эта выборка не даёт вывода о качестве retrieval в целом или production defaults. Точное чтение на pinned SHA не состоялось ни в одном варианте.

## Следующая пара E-tools-03 — Rust scenario-key retrieval

Протокол зарегистрирован до model requests для новой пары, 2026-11-01; источник — тот же immutable SHA `10419543422dbb9e799255a5762c21e26055e04d`. Это отдельный Explore sample query-formulation; он не held-out и не исправляет E-tools-02.

Одинаковый вопрос для A/B: «На закреплённом SHA объясни, из каких частей строится scenario key: перечисли входы и разделители, нормализацию текста и формат результата; процитируй точные `path:line` и полный SHA. Только чтение, без изменений».

- A broad query: `How the OpenSpec task graph gives each scenario a stable identity based on requirement and scenario content, and how whitespace affects it`.
- B targeted query: `scenario_key canonical_markdown task_graph.rs SHA256`.

Каждый вариант получает отдельную Explore session, один вызов `semantic_search_files` с соответствующим query, чтение только одного из возвращённых путей на pinned SHA и одинаковый лимит ответа. A затем B, последовательно, без ручных retries. Rubric accepted=1 только если ответ подтверждён на pinned source и включает raw requirement id, normalized requirement text, scenario name и normalized scenario text, NUL separators между этими четырьмя inputs, whitespace split/join-one-space normalization и lowercase hexadecimal SHA-256. Иначе accepted=0 с перечислением пропусков.

До model requests direct-tool preflight (не часть cohort) дал A соседние parser/render/spec files без `crates/spec/src/task_graph.rs`, а B включил этот файл в top-10 выдачи. Targeted read на SHA подтвердил в нём строку 440–465. Это проверка выбранных запросов и target, но не доказательство будущего model outcome. Если конкретный Run не получит target path в своём tool result, его нельзя читать или угадывать.

### Исполнение E-tools-03

| Вариант | Session / task / Run | Итог | Requests / calls | Input / output | Cache read / miss / write | Active latency | Credit |
|---|---|---|---:|---:|---:|---:|---:|
| A, broad | `80c4e185-13da-42d1-9b80-8a6c1cfa47bb` / `2178ed40-ea44-4532-c23b-102f4c35e6d5` / `166a0541-8d39-4c14-844f-2d836e5abdb3` | `accepted=0`; прочитан только нерелевантный `parser.rs`, модель не угадывала task-graph path | 8 / 7 | 36,224 / 1,354 | 22,912 / 13,312 / 0 | 29.245 s | 0.78 |
| B, targeted | `e2e85166-f7c8-4edf-b544-7a995e86bfda` / `ea45148f-d972-c82e-5e4c-63628ea82c70` / `caf3a0ed-a50c-4ed5-917e-4cc6c0a58322` | `accepted=1`; `task_graph.rs` найден, ответ верно описывает hashing inputs, separators, normalization и lowercase hex с точными citations | 7 / 6 | 26,796 / 1,173 | 21,760 / 5,036 / 0 | 25.873 s | 0.40 |
| Cohort total | — | 1 принятый ответ из 2 | 15 / 13 | 63,020 / 2,527 | 44,672 / 18,348 / 0 | — | 1.18 |

Фактическая модель и pins обоих Runs совпали: `deepseek-v4-flash`, Explore profile v61, deployment `924e1634-31a1-4631-9d52-36cabf8fbdd9` v8; source SHA также совпал. Image digest не удалось получить для обоих Jobs, поэтому строгая причинная эквивалентность не подтверждена. Все 15 receipts известны; у каждого currency, price source/version и amount_micros отсутствуют. Следовательно, 1.18 — provider credit на один принятый ответ для этой пары с включённой стоимостью неудачного A, а денежная цена unknown.

В этой паре targeted query обнаружил нужный source и дал принятый результат; broad query направил модель в соседний parser и дал отказ. Это один sample при неизвестном image pin, не оценка production default и не переносится на другие роли/strata.
