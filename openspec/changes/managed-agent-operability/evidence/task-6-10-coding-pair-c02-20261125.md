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

## Состояние на момент коммита

Протокол, rubric и правка `--marker-prefix` закоммичены до запросов зачётной
пары. Результаты добавляются после прогона обеих рук.
