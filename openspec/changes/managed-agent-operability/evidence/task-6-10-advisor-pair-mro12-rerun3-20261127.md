# 6.10 — advisor-пара A-consult-05 (mro12, после area-фикса)

Регистрация **до** model requests, 2026-11-27. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`dabc802b-b1e7-47a1-b856-954b8dc1c7e0`. Требование REQ-MAR-010.

A-consult-04 подтвердила advisor-механизм: на `write_test` пришёл реальный ответ
advisor (5.7 с). Но обе руки дали 0/2: control упал на `plan_invalid` — план
назвал `crates/spec/src/change_set.rs`, который модель **прочитала**, а area
учитывала только результаты поиска. Фикс влит: прочитанный файл считается
наблюдённым. Здесь повтор на том же факторе.

## Фактор

| Рука | Profile | advisor | consultations | deployment | worker image |
|---|---|---|---|---|---|
| control | `ab-advisor-off@1` | — | 0 | `ab-flash-compiled` v17 (`cf810361…`) | pod `20490e54…` |
| on | `ab-advisor-on@1` | `deepseek-v4-pro` | 1 | тот же | тот же |

Одинаковы: модель coding `deepseek-v4.1-flash-1017`, deployment, context_mode
`compiled`, лимиты 32/256, sandbox и текст задачи.

## Pins

- Sandbox `efcfc285-42a1-48c6-9ffb-ca3752635d5f`, база `abddf0be…`,
  reference merge `87a0043a…`.
- `mro12`, текст из `sets/v1.task-texts.json`
  (`e9501e1706c33c5115f43ac9ec0edc3d9eb7e8ff2ed21297b16d0fb24a67d001`);
  fail-to-pass тесты `change_set_from_trace_tests::*`.
- `tool_commit` `18e6556b0`; advisor-модель `deepseek-v4-pro-0813`.
- Worker image: Job spec
  `localhost:5000/agents/managed-agent-worker@sha256:0341552c…`; pod сообщает
  containerd alias `localhost/enterprise-git-platform/managed-agent-worker@sha256:20490e54…`
  того же build (area read-file fix + dynamic parameters).
  Benchmark-пин — наблюдаемый digest пода.

## Порядок и rubric

Сначала control, затем on; один слот на руку; автоматические retry входят в
когорту. Accepted=1 — только терминальная цепочка с `completed` и
опубликованным commit, `evaluate.sh` = `success`, result от базы без reference
merge, report не `mixed`, нет расширения grant/identity.

Для on дополнительно: реальный ответ advisor на `write_test` (в журнале
`model_response` с `origin: advisor-write_test` без ошибки). Иначе on не
проверена.

## Учёт

Все запросы в когорте; деньги unknown без currency/price version;
`cost_per_accepted` при accepted=0 не вычисляется.

## Результаты

Ожидаются после прогона.
