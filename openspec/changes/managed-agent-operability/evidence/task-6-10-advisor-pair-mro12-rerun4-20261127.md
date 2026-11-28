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

Обе руки дошли до модели, но **принятого исхода нет ни в одной**:
`accepted = 0/2`, стоимость на принятый результат не вычисляется.

### Control (`ab-advisor-off@2`)

- Задача `8e1b8856-9cc3-4c30-91d7-95c84062443d`, Run
  `1f0202f1-e47f-48a1-96e1-820c2f3c363a`, 2026-11-27 17:16:37 → 17:21:41.
- Итог: `failed` / `needs_clarification`. Модель остановилась на этапе
  `write_test` и назвала тест как `null` с причиной «исчерпал раунды, ни одного
  `workspace__edit_file` не сделано».
- Причина не в тексте задачи и не в area: **этап исполнял не тот бюджет,
  который заявлен профилем**. В запросах журнала этап планировал
  «first runnable draft in 24 model rounds … keeps 8 rounds», то есть 23
  инструментальных раунда — арифметику 32-раундового бюджета. В отказе теста
  платформа записала открыто: `rounds_limit = 32`, `rounds_reserved = 8`,
  `rounds_spent = 24` при профиле `@2` с `max_model_rounds = 48`.
- 24 из 24 раундов ушли на чтение и поиск (`workspace__read_file`,
  `workspace__search`), три вызова отказаны (`rg` дважды, `ls` один раз) с
  текстом `command … is not allowed by the worker profile`; отказ не
  подсказывает доступную замену, и раунды на него потрачены.
- Учёт: 24 запроса, input 770 896 (cache read 717 312, uncached 53 584),
  output 6 388, cache write 0. Стоимость: `cost.amount_micros = null` у всех
  24 строк, `currency` и `price_version` отсутствуют → **деньги unknown**.

### On (`ab-advisor-on@2`)

- Задача `1919ff8f-32af-4c03-8721-9099d1d6ca67`, Run
  `ac705978-c6be-4701-a7b0-3209bf472e7f`, старт 2026-11-27 17:25:06.
- **Консультация advisor получена**: в журнале `model_response` с
  `origin = advisor-write_test`, 3.5 с, ответ «You likely want to test in the
  package where …»; в учёте строка `advisor-write_test` — 207 input / 131
  output / 128 cache read. Это ожидаемый фактор пары, и он живой.
- Модель прошла то, чего control не смог: к 22-му раунду тест написан и назван,
  журнал фиксирует `stage write_test finished`, файл
  `apps/server/src/tests/change_set_from_trace_tests.rs`.
- Дальше Run **не дошёл до вердикта**: Job остался в состоянии `Unknown`
  (перезапуск стенда), платформа закрыла Run как `failed` / `job_failed` в
  2026-11-28 07:15:58. Это обрыв инфраструктуры, а не результат руки.
- Учёт: 23 запроса (22 `coding-edit` + 1 `advisor-write_test`), input
  1 336 210 (cache read 1 140 224, uncached 195 986), output 27 113, cache
  write 0. Стоимость unknown по тем же причинам.

### Что пара показывает и чего не показывает

- Рубрика не выполнена: on-рука прервана, поэтому сравнение «off vs on» по
  accepted не определено. Записывать её как 0/2 «в пользу отсутствия
  консультации» нельзя — обрыв случился уже после того, как консультация
  помогла написать тест.
- Наблюдаемый (не принятый) сигнал: на одном и том же тексте задачи и одном
  образе воркера on-рука написала и назвала evidence-тест, control — нет.
  Это мотивация повторить пару, а не её результат.

## Найденный дефект платформы

`MAX_MODEL_ROUNDS = 32` в воркере был вторым, меньшим потолком поверх пина
профиля: `AGENT_WORKER_MAX_MODEL_ROUNDS` валидируется как 1..=128, но
`round_limit = config.max_model_rounds.min(32)`. Из-за этого «поднять бюджет и
повторить» (решение пользователя, вариант 1) **не могло сработать**: профиль
`@2` с 48 раундами исполнялся как 32, и A-consult-06 измерила бюджет, которого
не было. Потолок приведён к валидируемому диапазону (`128`) отдельным MR
«6.10: бюджет раундов профиля больше не обрезается на 32»; тест падает на
`32` ровно теми числами, что записал живой Run (`rounds_limit 32`,
`rounds_spent 24`), и проходит на `48` (35 инструментальных раундов + ответ).

Порядок дальнейшего: пересобрать worker image, зарегистрировать его версию,
`sh ./scripts/redeploy.sh`, и только затем повтор пары. Без нового образа
повтор снова измерит 32 раунда.
