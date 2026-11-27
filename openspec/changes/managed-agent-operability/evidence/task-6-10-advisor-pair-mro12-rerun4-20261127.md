# 6.10 — advisor-пара A-consult-06 (mro12, бюджет 48 раундов)

Регистрация **до** model requests, 2026-11-27. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`ea56f513-6247-4799-84fa-c2e405dbfe12`. Требование REQ-MAR-010.

A-consult-05 показала: area-фикс и advisor работают, но обе руки исчерпали
32-раундовый бюджет; evidence-тест control упал по делу — модель добавила
`change_trace.rs`, но не зарегистрировала read-only MCP-инструмент
(`tool not found`). Здесь тот же фактор с бюджетом 48 раундов / 384 tool calls,
чтобы модель успела завершить регистрацию инструмента.

## Фактор

| Рука | Profile | advisor | consultations | deployment | worker image |
|---|---|---|---|---|---|
| control | `ab-advisor-off@2` | — | 0 | `ab-flash-compiled` v17 (`cf810361…`) | pod `20490e54…` |
| on | `ab-advisor-on@2` | `deepseek-v4-pro` | 1 | тот же | тот же |

Одинаковы: модель coding `deepseek-v4.1-flash-1017`, deployment, context_mode
`compiled`, sandbox и текст задачи. Лимиты рук: `max_model_rounds = 48`,
`max_tool_calls = 384` (единственное изменение против A-consult-05).

## Pins

- Sandbox `efcfc285-42a1-48c6-9ffb-ca3752635d5f`, база `abddf0be…`,
  reference merge `87a0043a…`.
- `mro12`, текст из `sets/v1.task-texts.json`
  (`e9501e1706c33c5115f43ac9ec0edc3d9eb7e8ff2ed21297b16d0fb24a67d001`);
  fail-to-pass тесты `change_set_from_trace_tests::*`.
- `tool_commit` `18e6556b0`; advisor-модель `deepseek-v4-pro-0813`.
- Worker image: Job spec
  `localhost:5000/agents/managed-agent-worker@sha256:0341552c…`; pod
  `…@sha256:20490e54…` (area read-file fix + dynamic parameters).

## Порядок и rubric

Сначала control, затем on; один слот на руку; автоматические retry входят в
когорту. Accepted=1 — только терминальная цепочка с `completed` и
опубликованным commit, `evaluate.sh` = `success`, result от базы без reference
merge, report не `mixed`, нет расширения grant/identity.

Для on дополнительно: реальный ответ advisor на `write_test`. Иначе on не
проверена.

## Учёт

Все запросы в когорте; деньги unknown без currency/price version;
`cost_per_accepted` при accepted=0 не вычисляется.

## Результаты

Ожидаются после прогона.
