# 6.10 — advisor-пара A-consult-07 (mro12, бюджет 48 раундов исполняется)

Регистрация **до** первого model request, 2026-11-28. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898` (6.10), операторский Run
`6a5fb5a6-536d-4113-bea4-5b0b92c08269`. Требование REQ-MAR-010.

A-consult-06 измерила не тот бюджет: профиль объявлял 48 раундов, а воркер
резал его константой 32 (`MAX_MODEL_ROUNDS`), поэтому обе руки стартовали
`write_test` с «runnable draft in 24 model rounds… keeps 8». Потолок приведён к
валидируемому диапазону 1..=128 (merge `8caee6bf`), воркер-образ пересобран из
master `87d0263a5` и зарегистрирован как `mwa-loc` v5. Здесь тот же протокол,
что в A-consult-06; единственное отличие — бюджет 48 действительно исполняется.

## Фактор

| Рука | Profile | advisor | consultations | deployment | worker image |
|---|---|---|---|---|---|
| control | `ab-advisor-off@2` | — | 0 | `ab-flash-compiled` v17 (`cf810361…`) | `mwa-loc` v5 (`31d42cf9…`) |
| on | `ab-advisor-on@2` | `deepseek-v4-pro-0813` | 1 | тот же | тот же |

Одинаковы: coding-модель `deepseek-v4.1-flash-1017`, deployment, context_mode
`compiled`, sandbox и текст задачи. Лимиты рук: `max_model_rounds = 48`,
`max_tool_calls = 384`.

## Pins

- Sandbox `efcfc285-42a1-48c6-9ffb-ca3752635d5f`, база `abddf0be…`,
  reference merge `87a0043a…`.
- `mro12`, текст из `sets/v1.task-texts.json`
  (`e9501e1706c33c5115f43ac9ec0edc3d9eb7e8ff2ed21297b16d0fb24a67d001`);
  fail-to-pass тесты `change_set_from_trace_tests::*`.
- `tool_commit` `87d0263a5` (master после `8caee6bf`); advisor-модель
  `deepseek-v4-pro-0813`.
- Worker image: реестр
  `localhost:5000/agents/managed-agent-worker@sha256:31d42cf9…`; pod alias
  `localhost/enterprise-git-platform/managed-agent-worker@sha256:7c6ad7b1…`
  (пересобран из `87d0263a5`, бюджет профиля исполняется).

## Порядок и rubric

Сначала control, затем on; маркеры `dbm-a08off` / `dbm-a08on`, по одному слоту
на руку; автоматические retry входят в когорту. Accepted=1 — только
терминальная цепочка с `completed` и опубликованным commit, `evaluate.sh` =
`success`, result от базы без reference merge, report не `mixed`, нет
расширения grant/identity.

Для on дополнительно: реальный ответ advisor на `write_test` (`origin =
advisor-write_test`, непустой текст).

Отдельная проверка бюджета (не рубрика): в первом запросе `write_test` каждой
руки должно быть «runnable draft in 36 model rounds… keeps 12», а `rounds_limit`
в данных отказа — 48. Если снова 24/8, образ не подхватился, и пара снова
недискриминативна.

## Учёт

Все запросы в когорте, включая advisor и неудачные попытки; деньги unknown без
currency/price version; `total_credit` — провайдерские единицы, нижняя граница;
`cost_per_accepted` при accepted=0 не вычисляется.

## Результаты

Ожидаются после прогона.
