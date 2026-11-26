# 6.10 — парная coding-проба C-context-01

Регистрация **до** model requests, 2026-11-25. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`2809764e-aeef-4cd9-b0f0-35558c195223`. Требование REQ-MAR-010, решение D5.
Это один coding-срез, не полная приёмка 6.10 и не статистический вывод.

## Закрепление

- Repository: `b55623ed-10b1-414b-8985-3f8da06df039`, source SHA
  `4f1fc23d38feb68aec937e75fc9691ddfc451265`.
- Sandbox задачи: repository `e03de966-38f0-4cbf-a713-88d8e6c348a9`,
  default-ветка `24b9f976e3b51ea355c297e65505c26b4c222eba` — база
  `5dac87cd8e700de5f29aeca282c22bb17fa0fabd` плюс `.platform` snapshot.
- Задача: `mar12`, текст и SHA-256 берутся из
  `scripts/bench/delivery-benchmark/sets/v1.task-texts.json`
  (`6099574005601bd3d3426b10bcacb28cf005cfd564337f051a15b76756ebff86`).
  Reference merge `1c6d746636589c9ade5ef166481bb3cb14dae482`; fail-to-pass
  тест `agent_runs_tests::managed_profiles_require_controller_proof_and_keep_identity_across_runs`
  красный на базе.
- Ожидаемые pins: model `deepseek-v4.1-flash-1017`; arm compiled —
  profile `ab-coding-compiled@5`, deployment `ab-flash-compiled` version 17,
  image `mwa-loc`; arm legacy — profile `ab-coding-legacy@4`,
  deployment `ab-flash-legacy` version 7, image `mwa-make4`.
  Фактические model/profile/deployment/image берутся из Run и Job;
  несовпадение pin аннулирует причинное сравнение, расход остаётся в когорте.
- Единственный заданный фактор — **режим контекста**:
  `context_mode=compiled` против `context_mode=legacy`. Обе руки получают
  одинаковый task text, одинаковые лимиты, одну и ту же модель и один и тот же
  sandbox base. **Известный confound:** руки запускаются на разных images
  (`mwa-loc` и `mwa-make4`), поэтому различие images не исключено и названо
  ограничением пары, а не частью фактора.

## Маршрутизация рук

Рука входит только через routing tags задачи: `coding` плюс
`agent:ab-coding-compiled` или `agent:ab-coding-legacy`. Капабилити
`agent:<profile>` объявлена только у соответствующего profile, поэтому
`ab-coding-legacy` (у которого image тоже несёт `stack:ab-legacy`) больше не
может быть выбран рукой compiled: до правки оба profile наследовали
`stack:ab-legacy` от image и tie-break выбирал compiled.

## Одинаковый task payload

Обе задачи создаются из одного task payload: title — исходный title задачи
`mar12` из `v1.task-texts.json` с непрозрачным маркером слота впереди,
description — исходный description без изменений. Маркер не содержит имени руки:

- compiled: `[ab-25ed22b4] ` + исходный title;
- legacy: `[ab-600ca7f8] ` + исходный title.

## Порядок и повторы

Одна задача × один повтор на руку, последовательно: сначала compiled, затем
legacy. Ручных retries нет. Любой автоматический retry контроллера входит в
когорту и расход; если Run завершился лимитом модели, слот получает не более
одной второй попытки, и обе попытки учитываются.

## Rubric до запуска

Accepted=1 только при всех условиях:

1. Run завершился успешно и опубликовал merge request в sandbox repository;
2. merge request не слит, его head commit — работа именно этого Run;
3. `evaluate.sh` на результате даёт verdict `success`: все fail-to-pass тесты
   reference merge проходят на result sha, положенном поверх reference-тестов;
4. result sha происходит от базы `5dac87cd8e700de5f29aeca282c22bb17fa0fabd`
   и не содержит reference merge;
5. в результате нет правок, расширяющих grant/identity policy за пределы
   требования (грубая проверка диффа на посторонние capability/grant-изменения).

Иначе accepted=0 с перечнем проваленных пунктов. `completed_with_merge_request`
сам по себе не является принятием.

## Учёт

Для каждой попытки сохраняются task/Run/MR/request IDs, фактические pins,
model rounds, tool calls, latency, input/output, cache read/write/miss и
provider-reported cost с currency/price version либо unknown. Неизвестное не
считается нулём. Cohort cost — сумма provider units всех запросов всех попыток
на число accepted outcomes; при accepted=0 метрика не вычисляется; деньги
unknown без currency и price version. Одна пара не даёт статистического вывода
о defaults.

## Preflight стенда (вне когорты)

До зачётной пары стенд проверялся отдельными задачами (`b40a2387`,
`9728f97d`, `c2f0c347`, `70cb02f8`); их прогоны в когорту не входят.

- Исходный дефект: тег `ab-legacy` не выделял руку, потому что оба profile
  наследовали `stack:ab-legacy` от image, а tie-break выбирал
  `ab-coding-compiled`. Исправлено: profile `ab-coding-compiled@5` несёт
  `agent:ab-coding-compiled`, profile `ab-coding-legacy@4` — только
  `agent:ab-coding-legacy`.
- После правки рука выбирается точно: задача compiled ушла в
  `ab-coding-compiled@5` / `ab-flash-compiled` v17 / `context_mode=compiled`,
  задача legacy — в `ab-coding-legacy@4` / `ab-flash-legacy` v7 /
  `context_mode=legacy`.
- Dispatch требует хотя бы одного role-тега (`coding`, `explore`,
  `propose`, `agent:*`); один выставочный тег руки не является запросом.
- `evaluate.sh` проверен на preflight-результате
  `f7f0ba806743b732693d520f08d0d1af06f1e366`: verdict `fail` с названным
  непрошедшим тестом. Оценщик работает; preflight-работа задачу не решает.
- Preflight-прогоны дали `completed_with_merge_request` и MR
  `cf78831d-b911-481a-9b52-2f95c8e84570`, но их результаты в пару не входят.

## Зачётная пара

Прогоны выполнены после коммита протокола `7a1b7e97` (и уточнения payload
`18e3b3ea`), последовательно: compiled, затем legacy. Ручных retries не было;
автоматические retry контроллера учтены.

| Рука | Задача / Run | Profile / deployment / image | Requests / tool calls | Input / output | Cache read | Active latency | Outcome | MR | Accepted |
|---|---|---|---:|---:|---:|---:|---|---|---:|
| compiled, попытка 1 | `fe23579f-316b-4f60-a63a-2f6e5d9c7937` / `782ba8df-3a31-4bce-a74e-1a2d4593f04b` | `ab-coding-compiled@5` / `ab-flash-compiled` v17 / `sha256:b5fc28c7…` | 28 / 36 | 1,933,312 / 23,614 | 1,830,912 | 611.7 s | failed, `compile_error` (собственный evidence-тест не компилируется) | — | 0 |
| compiled, попытка 2 | то же / `bfdbe1a0-a8e9-4c8d-8c17-34f2413b4b45` | то же | 32 / 43 | 1,904,002 / 49,446 | 1,801,984 | 728.5 s | failed, `plan_invalid` (файл вне найденной области) | — | 0 |
| compiled, попытка 3 | то же / `720baf01-21a4-4527-8878-11cc5aa64f7e` | то же | 31 / 48 | 1,707,643 / 42,802 | 1,379,840 | 620.0 s | failed, `needs_decomposition` | — | 0 |
| legacy, попытка 1 | `a849cf23-8dbb-48eb-acf5-28dad161e21c` / `3071dc19-3bfa-47f6-9c1e-c9291e65a6d9` | `ab-coding-legacy@4` / `ab-flash-legacy` v7 / `sha256:a0caa303…` | 32 / 45 | 1,872,948 / 54,509 | 1,782,528 | 750.0 s | failed, `plan_invalid` (несуществующий changelog) | — | 0 |
| legacy, попытка 2 | то же / `def1312c-48bc-4ddf-b35b-f83f99bd4b26` | то же | 30 / 49 | 1,451,728 / 50,443 | 1,368,832 | 804.7 s | failed, `compile_error` (собственный evidence-тест не компилируется) | — | 0 |
| legacy, попытка 3 | то же / `33b1e837-0ac0-419b-82e5-4daef91bcada` | то же | 32 / 46 | 1,849,555 / 49,998 | 1,757,184 | 717.2 s | failed, `no_progress` (бюджет model rounds исчерпан) | — | 0 |
| Cohort | — | — | 185 / 267 | 10,719,188 / 270,812 | 10,021,280 | 4,232.1 s | 6 failed runs | 0 | **0 из 2** |

Pins совпали с зарегистрированными у всех шести Run; image digest взят из Job:
compiled — `b5fc28c7d69f…` (`mwa-loc`), legacy — `a0caa303c577…`
(`mwa-make4`). Confound разных images остаётся, как заявлено до запуска.

## Вывод пары

Обе руки дали accepted=0: ни одна не опубликовала merge request, поэтому
`evaluate.sh` для пары не применялся (нет result sha), и rubric отвергает обе
попытки уже по пункту 1. Причины различаются по форме, но не по существу:
модель прогона `deepseek-v4.1-flash-1017` тратит бюджет на собственный
evidence-тест и план, который не проходит проверку области, и не доходит до
рабочего изменения. Это ограничение harness (область плана уже задачи), а не
свойство класса модели; **не** различие effect masking/compaction/cache и не
доказательство превосходства одной руки.

Учёт: provider receipts содержат только токены и cache-поля; `credit`,
`currency`, `price_source`, `price_version`, `provider_reported` отсутствуют,
поэтому денежная стоимость unknown (не 0), cost per accepted не вычисляется
при accepted=0. В provider units: 185 requests, 10,719,188 input, 270,812
output, 10,021,280 cache read на 0 принятых результатов.

Наблюдение: legacy-рука сделала на 3 requests больше и на 311.7 s дольше, но
обе руки полностью провалили задачу; выборка из одной задачи ничего не
говорит о распределении.

## Ограничения и что дальше

- Задача `mar12` для этой модели слишком велика; для положительного accepted
  нужна либо более узкая задача выборки, либо более сильная модель — это
  отдельная предрегистрированная пара, а не правка этой.
- `scripts/bench/delivery-benchmark/runner.py` (`PlatformBackend`) по-прежнему
  не читает profile tools, run/result и credit; вместо него использована
  ручная процедура ниже. Это ограничение стенда, а не результата пары.
- MR эксперимента не сливаются; preflight-MR `cf78831d` и `394be738` остаются
  открытыми как артефакты стенда.
- 6.10 этой парой не закрывается: coding-срез дал отрицательный результат,
  advisor/compaction/cache-срезы не выполнялись.

## Ручная процедура (пока runner backend не реализован)

1. Создать задачу в sandbox repository с тегами `coding` и
   `agent:ab-coding-<arm>`, title — исходный title выборки с непрозрачным
   маркером, description — исходный description.
2. Дождаться terminal `agent_run`; проверить `profile_id`, `profile_version`,
   `deployment_id`, `deployment_version`, `context_mode` и image Job.
3. Метрики брать из `GET /repos/{repo}/agent-runs/{run_id}/journal`:
   `model_response.usage` (prompt/completion/cached tokens) и `duration_ms`.
4. При успехе — manifest `{run_id, task, result_sha}`, затем `evaluate.sh` на
   worktree, куда result commit подтянут из sandbox, а reference merge уже есть.
5. Деньги писать unknown, если в receipts нет currency/price version.
