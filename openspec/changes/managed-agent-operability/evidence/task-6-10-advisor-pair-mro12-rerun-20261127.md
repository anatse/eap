# 6.10 — advisor-пара A-consult-03 (mro12, повтор после фиксов)

Регистрация **до** model requests, 2026-11-27. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`6854eddf-45a2-48a9-9ac0-0e501ff0d9ab`. Требование REQ-MAR-010.

A-consult-02 не измерила advisor: on-рука упала на `write_test` до `plan`, а
advisor вызывался только на `plan`/`edit`. Этот повтор идёт после слияния
`de9d1ad9d`, где advisor вызывается и на `write_test` (REQ-ACI-035), а
grant-токен живёт всю длину Run по конфигу `APP_AGENT_RUN_GRANT_TTL_SECONDS`
(REQ-AEP-010).

## Фактор

| Рука | Profile | advisor | consultations | deployment | worker image |
|---|---|---|---|---|---|
| control | `ab-advisor-off@1` | — | 0 | `ab-flash-compiled` v17 (`cf810361…`) | `mwa-loc` v3 |
| on | `ab-advisor-on@1` | `deepseek-v4-pro` | 1 | тот же | тот же |

Одинаковы: модель coding `deepseek-v4.1-flash-1017`, deployment, context_mode
`compiled`, лимиты 32/256, sandbox и текст задачи. Advisor — только через
настоящую stage consultation (REQ-ACI-016); реальность ответа проверяется по
журналу (`origin: advisor-*`).

## Pins

- Sandbox `efcfc285-42a1-48c6-9ffb-ca3752635d5f`, база `abddf0be…`,
  reference merge `87a0043a…`.
- `mro12`, текст из `sets/v1.task-texts.json`
  (`e9501e1706c33c5115f43ac9ec0edc3d9eb7e8ff2ed21297b16d0fb24a67d001`);
  fail-to-pass тесты `change_set_from_trace_tests::*` (3 шт.).
- `tool_commit` `de9d1ad9d`; advisor-модель `deepseek-v4-pro-0813`.
- Worker image: Job spec тянет
  `localhost:5000/agents/managed-agent-worker@sha256:54adebf1…` (каталог
  `mwa-loc` v3, сборка из `de9d1ad9d`); pod сообщает containerd alias
  `localhost/enterprise-git-platform/managed-agent-worker@sha256:448ee7fd…`
  того же билда. Benchmark-пин берёт наблюдаемый digest пода (`448ee7fd…`),
  чтобы report не был `mixed`; доказательство соответствия — Job spec и
  `imageID` пода.

## Порядок

Сначала control, затем on, один слот на руку. Автоматические retry входят в
когорту. Ручных retry нет.

## Rubric

Accepted=1 для руки только при: цепочка терминальна и последняя попытка
`completed` с опубликованным commit; `evaluate.sh` на result sha — `success`;
result от базы и не содержит reference merge; report не `mixed`; в диффе нет
расширения grant/identity.

Для on дополнительно: минимум одна реальная advisor-консультация с receipt
(`origin: advisor-*`), в том числе на `write_test`; иначе on не проверена и в
пары не идёт.

## Учёт

Все запросы, включая advisor, в когорте: requests, input/output, cache,
latency, provider units; деньги unknown без currency/price version. При
accepted=0 cost per accepted не вычисляется.

## Результаты

Ожидаются после прогона. Этот документ фиксирует протокол **до** первого
платного запроса.
