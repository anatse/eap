# 6.10 — парная coding-проба C-context-02 (mar69, baseline.py)

Регистрация **до** model requests, 2026-11-25. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`2809764e-aeef-4cd9-b0f0-35558c195223`. Требование REQ-MAR-010.
Продолжение пары C-context-01: там обе руки провалили `mar12` настолько, что
не опубликовали MR; здесь берётся задача меньшего объёма и поддерживаемый
живой harness `scripts/bench/delivery-benchmark/baseline.py` (delivery-
benchmark 4.1), а не `runner.py` с незаполненным `PlatformBackend`.

## Закрепление

- Repository: `b55623ed-10b1-414b-8985-3f8da06df039`, `tool_commit` — голова
  этой ветки (пишется в `config.json` до первого слота).
- Sandbox задачи: repository `e0c4f045-6f1b-4824-b8c0-2ae12cb0315c`,
  default-ветка `953bd81d` = база `0648873efbd2a9a4e2fbbc5f6681031805e492d9`
  плюс один `.platform` snapshot-коммит.
- Задача: `mar69`, title/description из
  `scripts/bench/delivery-benchmark/sets/v1.task-texts.json`
  (`1dff4681904a60476a73db35c932745edbccc0fe74d1de0a444d42acc0c92b61`).
  Reference merge `8339ca89a17aa1da01ef7b787269fbf5f72ff12a`
  (18 файлов, +535/−32), fail-to-pass тест
  `proposals_tests::a_second_invalid_proposal_ends_the_run_as_proposal_invalid_with_no_merge_request_and_no_template`.
- `set_version`: `v1`. `platform_snapshot_digest`:
  `95b9f38f40626890f48548d69cca123d2285b058dd1b978fab7ebc5edbd35a80`
  (тот же snapshot набора). `process_definition_version` и `tool_list_hash`
  остаются `unobserved`: платформа не отдаёт их per-run, отчёт помечает их
  непроверенными, а не совпавшими.

## Руки

Рука входит только тегами задачи: `coding` плюс
`agent:ab-coding-compiled` или `agent:ab-coding-legacy`. Капабилити
`agent:<profile>` объявлена только у соответствующего profile; image обеих рук
несёт оба stack-тега, поэтому без этой правки tie-break выбирал compiled.

| Рука | Profile | Deployment | Worker image digest | Маркер |
|---|---|---|---|---|
| compiled | `ab-coding-compiled@5` | `cf810361-5d70-4e3d-b8fa-92b22fb78461` v17, `context_mode=compiled` | `sha256:b5fc28c7d69f7b55188949bc054665e9a07c2c1c25e26ce20d31df3c3c57d20f` | `[dbm-c02c-…]` |
| legacy | `ab-coding-legacy@4` | `fc9d5818-e629-43e7-a5a8-5aa61e8fa21c` v7, `context_mode=legacy` | `sha256:a0caa303c577c54a8ef65b3834b6a1ad9a091acf6fd136296e0a23a71ee24097` | `[dbm-c02l-…]` |

**Confound:** руки запускаются на разных images (`mwa-loc` vs `mwa-make4`),
как и в C-context-01. Это ограничение пары, а не часть фактора
`context_mode`.

## Изменение harness

`baseline.py` находил задачу слота по маркеру `[dbm-<hash>]` и не различал
руки, поэтому вторая рука той же задачи приняла бы задачу первой (в
репозитории один sandbox). Добавлен `--marker-prefix` (по умолчанию `dbm`),
меняющий только префикс маркера; слот, task text, теги руки и ledger не
меняются. Тест: `baseline_test.py`, 29 тестов, зелёные.

## Команды (по одной руке, последовательно)

```
python3 -I baseline.py run --set sets/v1.json --texts sets/v1.task-texts.json \
  --sandboxes sets/v1.sandboxes.json --ledger <arm>/ledger.jsonl \
  --config <arm>/config.json --config-input <arm>/config-input.json \
  --base-url https://127.0.0.1:8080 --insecure --tasks mar69 --repeats 1 \
  --tags coding,agent:ab-coding-<arm> --marker-prefix dbm-c02<arm> \
  --worktree <spare worktree> --evaluation-out <arm>/eval \
  --trial-deadline 14400
python3 -I baseline.py report --set sets/v1.json --sandboxes sets/v1.sandboxes.json \
  --ledger <arm>/ledger.jsonl --config <arm>/config.json --base-url https://127.0.0.1:8080 --insecure
```

Один слот на руку, повтор 1; сначала compiled, затем legacy. Ручных retries
нет. Автоматические retry контроллера входят в цепочку и в кредит; порог
DBM-D10 (первые 6 испытаний > 200 кредита, весь прогон > 600) остаётся
включённым.

## Rubric до запуска

Accepted=1 для руки только при всех условиях:

1. цепочка слота терминальна, последняя попытка `completed` и опубликовала
   commit (`baseline.result_of` нашёл `published commit <sha>`);
2. `evaluate.sh` на этом sha даёт verdict `success` (все fail-to-pass тесты
   reference merge зелёные), и verdict записан в отчёте как
   `evaluator_passed: true`;
3. result sha происходит от базы `0648873e…` и не содержит reference merge;
4. отчёт `baseline.py report` не помечает прогон `mixed` (наблюдаемые
   profile/deployment/image совпали с pin);
5. в диффе результата нет правок, расширяющих grant/identity policy.

Если прогон успешен, но result commit отсутствует в worktree оценки, он
подтягивается из sandbox в worktree до `evaluate.sh`; это фиксируется в
evidence. Оценка не меняет manifest.

## Учёт

Для каждой попытки сохраняются task/Run/MR IDs, фактические pins, requests,
rounds, tool calls, latency, input/output, cache read/write/miss и
provider-reported cost с currency/price version либо unknown. `baseline.py`
читает кредит из chain receipts; при отсутствии `reported_cost` он пишет
`lower_bound: true` и `unknown_runs`, а не 0. При accepted=0 cost per accepted
не вычисляется; деньги unknown без currency и price version.

## Результаты

Обе руки прогнаны после коммита протокола и правки harness. Ручных retries нет;
автоматические retry контроллера вошли в цепочку. Ни одна рука не опубликовала
MR, поэтому `evaluate.sh` не вызывался: `verdict: null` в ledger.

| Рука | Задача / Run | Requests / tool calls | Input / output | Cache read | Active latency | Outcome | MR | Accepted |
|---|---|---|---:|---:|---:|---|---|---:|
| compiled, попытка 1 | `e7388048-57af-4b97-839e-afe90cf93c85` / `80463bd9-208a-4886-bfa4-a38691d3e2c6` | 33 / 43 | 1,922,555 / 47,248 | 1,836,544 | 670.6 s | failed, `plan_invalid`: `crates/model-core/src/usage.rs` и `lib.rs` вне найденной области | — | 0 |
| compiled, попытка 2 | то же / `53882143-ba70-4a48-9f88-1699d48a2bfa` | 32 / 45 | 1,654,355 / 48,711 | 1,561,600 | 580.1 s | failed, `no_progress`: исчерпан бюджет model rounds | — | 0 |
| legacy, попытка 1 | `a051cc6b-13e9-4431-b015-38c0d60960f2` / `631ac345-3b4e-4b5f-8e03-2bca57d1613e` | 29 / 40 | 1,189,514 / 37,406 | 1,120,000 | 515.6 s | failed, `plan_invalid`: `crates/model-core/src/lib.rs` вне найденной области | — | 0 |
| legacy, попытка 2 | то же / `e8dac28d-3642-4141-a529-42919a2b65c2` | 26 / 62 | 1,914,265 / 63,917 | 1,802,240 | 854.9 s | failed, `needs_decomposition`: две попытки не составили план | — | 0 |
| Cohort | — | 120 / 190 | 6,681,689 / 197,282 | 6,320,384 | 2,621.2 s | 4 failed runs | 0 | **0 из 2** |

Отчёты `baseline.py report` (приложены JSON):

- compiled: `accepted 0/1`, `total_credit 0` при двух `unknown_credit_runs`,
  `cost_per_accepted: null`, `cost_is_lower_bound: true`, `mixed: false`;
- legacy: те же значения, `mixed: false`;
- наблюдаемые profile/deployment/image совпали с pin у всех четырёх Run,
  image digest подтверждён Job'ами (см. ledger и pin выше).

## Вывод пары

Обе руки дали accepted=0 и одинаковый класс провала: сначала
`plan_invalid` — планировщик предлагает файлы `crates/model-core/src/*`,
которые стадия locate объявила вне области задачи, затем вторая попытка
упирается в бюджет раундов или уходит в декомпозицию. Ни одна рука не дошла до
правки, поэтому различие `context_mode=compiled`/`legacy` не проявилось и
причинного вывода о нём нет. Это согласуется с baseline v1 (0 из 24 на
`deepseek-v4-flash`) и с парой C-context-01.

Отдельное наблюдение: `plan_invalid` с «файл вне найденной области» повторился
на обеих руках и на обеих задачах (mar12, mar69). Это похоже на системную
проблему стадии locate/area, а не на свойство задачи; вынесено отдельным
дефектом.

Учёт: во всех четырёх Run нет `reported_cost`; `total_credit 0` — это нижняя
граница при неизвестной стоимости, а не бесплатный прогон. Деньги unknown,
`cost_per_accepted` при accepted=0 не вычисляется. В provider units: 120
requests, 6,681,689 input, 197,282 output, 6,320,384 cache read на 0 принятых.

## Ограничения

- Одна задача × один повтор на руку; статистического вывода нет.
- Руки на разных images (`mwa-loc` vs `mwa-make4`) — confound, заявленный
  до запуска.
- `process_definition_version`, `tool_list_hash`, `platform_snapshot_digest`,
  `set_version`, `tool_commit` платформа не отдаёт per-run: отчёт помечает их
  `unverified`, а не совпавшими.
- 6.10 этой парой не закрывается: coding-срез снова отрицательный,
  advisor/compaction/cache не выполнялись.

## Приложение

Отчёты `baseline.py report` лежат рядом как
`c02-compiled-report-20261125.json` и `c02-legacy-report-20261125.json`.

Повторная приёмка REQ-MAR-012 выполнена на этой голове ветки: первая попытка
не стартовала из-за инфраструктурного сбоя kubelet (на узле был выключен
IPv6 loopback, и создание Job падало на `https://[::1]:8443`), поэтому Job не
создавался; к результатам пары это отношения не имеет.

Приёмка REQ-MAR-012 на этой голове: execution `501d6476-2435-41e8-8d22-bf73a3e26ad9`,
status `succeeded`, финиш 2026-11-26T07:01:14Z; проверки `ci/managed-proposal-repair`
и `ci/managed-proposal-repair-worker` завершились успешно.
