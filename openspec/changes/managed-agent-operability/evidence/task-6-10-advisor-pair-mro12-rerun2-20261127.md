# 6.10 — advisor-пара A-consult-04 (mro12, повтор после admission-фикса)

Регистрация **до** model requests, 2026-11-27. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`6854eddf-45a2-48a9-9ac0-0e501ff0d9ab`. Требование REQ-MAR-010.

A-consult-03 показала: advisor вызывается на `write_test` (REQ-ACI-035), но
admission в `model-core` разрешал только `advisor-plan`/`advisor-failure` и
отвечал `403 request_not_allowed`. Фикс влит в `8493fd978`; здесь повтор на том
же факторе.

## Фактор

| Рука | Profile | advisor | consultations | deployment | worker image |
|---|---|---|---|---|---|
| control | `ab-advisor-off@1` | — | 0 | `ab-flash-compiled` v17 (`cf810361…`) | pod `448ee7fd…` |
| on | `ab-advisor-on@1` | `deepseek-v4-pro` | 1 | тот же | тот же |

Одинаковы: модель coding `deepseek-v4.1-flash-1017`, deployment, context_mode
`compiled`, лимиты 32/256, sandbox и текст задачи.

## Pins

- Sandbox `efcfc285-42a1-48c6-9ffb-ca3752635d5f`, база `abddf0be…`,
  reference merge `87a0043a…`.
- `mro12`, текст из `sets/v1.task-texts.json`
  (`e9501e1706c33c5115f43ac9ec0edc3d9eb7e8ff2ed21297b16d0fb24a67d001`);
  fail-to-pass тесты `change_set_from_trace_tests::*`.
- `tool_commit` `8493fd978`; advisor-модель `deepseek-v4-pro-0813`.
- Worker image: Job spec
  `localhost:5000/agents/managed-agent-worker@sha256:54adebf1…`; pod сообщает
  containerd alias `localhost/enterprise-git-platform/managed-agent-worker@sha256:448ee7fd…`
  того же image (подтверждено kubelet, один image под тремя именами).
  Benchmark-пин берёт наблюдаемый digest пода.

## Порядок и rubric

Сначала control, затем on; один слот на руку; автоматические retry входят в
когорту. Accepted=1 — только терминальная цепочка с `completed` и
опубликованным commit, `evaluate.sh` = `success`, result от базы без reference
merge, report не `mixed`, нет расширения grant/identity.

Для on дополнительно: реальный ответ advisor на `write_test` (не 403): в
журнале `model_response` с `origin: advisor-write_test` и без ошибки. Иначе on
не проверена.

## Учёт

Все запросы в когорте; деньги unknown без currency/price version;
`cost_per_accepted` при accepted=0 не вычисляется. Aborted-попытки предыдущих
пар (`a56982f4`, `0e891611`, `f608fd89`) в эту пару не входят и учтены в
A-consult-03.

## Результаты

| Рука | Задача / Runs | Requests | Input / output | Cache read | Outcome | Accepted |
|---|---|---|---:|---:|---|---:|
| control | `1f73245f` / `492d8295` + `245f0a46` | 25 + 32 = 57 | 2 800 670 / 68 292 | 2 648 832 | попытка 1 `plan_invalid` (`crates/spec/src/change_set.rs` вне area); попытка 2 `no_progress` (бюджет 32 раундов) | 0 |
| on | `9e39c912` / `b3d8c4d6` | 31 edit + 1 plan + 1 advisor = 33 | 1 520 830 / 18 407 | 1 444 864 | advisor на `write_test` **ответил**; затем `no_progress` (бюджет 32 раундов) | 0 |

**Advisor-механизм подтверждён живым прогоном.** В журнале on-руки:

- `seq 2` — `model_request`, `origin: advisor-write_test`, advisor-развёртывание
  `deepseek-v4-pro` (пин `f26ccc5a…` v6);
- `seq 3` — `model_response`, тот же origin, **ошибки нет**, `duration_ms: 5705`,
  input 207 / output 110.

То есть после admission-фикса `8493fd978` реальная консультация на `write_test`
состоялась, а не была отвергнута. Это закрывает вопрос «достижим ли advisor на
раннем этапе»: достижим.

**Качество по-прежнему 0/2.** Control упал на `plan_invalid` (area уже
`crates/spec/src/change_set.rs`) и на бюджете раундов; on — на бюджете раундов
после реальной консультации. Обе руки `accepted = 0`, `cost_per_accepted` не
вычисляется.

**Отчёт `baseline.py report`:** `mixed = false` для обеих рук;
`unverified` — только не наблюдаемые per-run поля (`set_version`,
`process_definition_version`, `tool_list_hash`, `platform_snapshot_digest`,
`tool_commit`). `total_credit` on = 0.08 (provider units), off = 0 при
неизвестной цене. Деньги **unknown**: currency/price version отсутствуют.

**Вывод.** Фактор advisor измерен на уровне механизма (реальная консультация),
но не на уровне качества: обе руки не дали принятого результата, поэтому
сравнение accepted/cost per accepted для advisor пока не существует. Следующий
шаг — либо расширить area так, чтобы `crates/spec/src/change_set.rs` входил в
план (отдельный дефект), либо взять задачу, где обе руки доходят до
результата; compaction/cache срезы ждут этого же.

**Aborted (в пару не входят):** `a56982f4` (неверный пин), `0e891611`
(внеочередной on), `f608fd89` (advisor 403 до admission-фикса). Они учтены в
A-consult-03.
