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

| Рука | Задача / Run | Requests | Input / output | Cache read | Warm reqs | Outcome | Accepted |
|---|---|---|---:|---:|---:|---|---:|
| control | `f2fab2d3` / `5569305c` | 32 | 1 600 622 / 16 849 | 1 522 176 | 31 | failed: `no_progress` (исчерпан бюджет 32 раундов профиля) | 0 |
| on | `f1cd56d6` / `f608fd89` | 14 | 447 180 / 2 392 | 384 768 | 12 | остановлен оператором: advisor на `write_test` вызван, но admission ответил `403 request_not_allowed` | 0 |

**Главное: advisor теперь достижим на `write_test`.** В журнале on-руки
`seq 2` — `model_request` с `origin: advisor-write_test` на advisor-развёртывание
`deepseek-v4-pro` (пин `f26ccc5a…` v6), `seq 3` — `model_response` с тем же
origin и `HTTP 403 {"code":"request_not_allowed"}`. То есть вызов состоялся, но
admission отказал **до модели**.

**Причина 403 (дефект платформы).** `model-core::ledger_postgres::
managed_deployment_is_bound_to_run` считал advisor-запросом только
`advisor-plan` и `advisor-failure`; origin `advisor-write_test` не подходил ни
под advisor-, ни под executor-ветку. Живой Run `f608fd89` это и показал.
Исправление — MR **«Advisor на write_test: admission принимает advisor-* (REQ-ACI-035)»**:
признак advisor-запроса теперь `advisor-%`, версия deployment в admission
выбирается по тому же признаку, тест расширен на `advisor-write_test`.

**Пара не измерена.** Control упал на бюджете раундов, on не получил реальной
консультации (403). В данные об эффекте advisor эти прогоны не идут.

**Aborted, в пару не входят и учтены отдельно:**
- `a56982f4` (`da8b9e94`) — первая control-попытка с неверным пином
  (registry digest вместо containerd alias того же билда), `failed job_failed`;
- `0e891611` (`f4325a26`) — on-ран, стартовавший вне очереди при восстановлении
  стенда, переведён в `cancelled` до содержательной работы;
- `f608fd89` (`f1cd56d6`) — on-ран этой пары, остановлен после 403 advisor.

**Учёт.** `total_credit` = 0 при неизвестной цене; provider cost `credit` и
currency/price version отсутствуют — деньги **unknown**, не ноль.
`cost_per_accepted` не вычисляется: accepted = 0. Все failed/aborted попытки
перечислены выше и не выдаются за бесплатные.

**Следующий шаг.** Слить MR с admission-фиксом, `redeploy.sh`, затем повторить
A-consult-03 (новый маркер) и проверить, что on-рука получает реальный ответ
advisor на `write_test` и закрывается без 401/journal gap.

Пины прогона: worker image `localhost/enterprise-git-platform/managed-agent-worker@sha256:448ee7fd…`
(alias Job spec `localhost:5000/agents/managed-agent-worker@sha256:54adebf1…` — один и тот же image,
подтверждено kubelet), `tool_commit de9d1ad9d`, deployment `cf810361` v17,
profiles `ab-advisor-off@1` / `ab-advisor-on@1`, sandbox `efcfc285…`, задача `mro12`.
