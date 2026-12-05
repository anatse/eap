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

| Рука | Задача / Runs | Requests | Input / output | Cache read | Outcome | Accepted |
|---|---|---|---:|---:|---|---:|
| control | `0cea0ff8` / `4c60d01f` + `5fd27233` | 32 + 32 = 64 | 3 508 302 / 72 527 | 3 221 504 | попытка 1 — evidence-тест выполнил **0 тестов**; попытка 2 — `no_progress` (32 раунда) | 0 |
| on | `832081b3` / `14d97147` | 31 edit + 1 plan + 1 advisor = 33 | 1 480 302 / 16 582 | 1 403 648 | advisor на `write_test` **ответил** (207/187, без ошибки); затем `no_progress` | 0 |

**Area-фикс сработал.** Ни одна попытка не упала в `plan_invalid`: модель смогла
назвать в плане файл, который прочитала (`crates/spec/src/change_set.rs`), и
дошла до edit.

**Попытка `4c60d01f` упала на реальном evidence-тесте.** `running 0 tests` в
начале вывода — это `prove_red`-рунг; сам evidence-тест после edit выполнился
(1 тест) и упал по делу:

`tests::change_set_from_trace_tests::the_set_of_a_change_reads_the_same_over_mcp_as_over_the_tool_only_reads`
→ `{"code":-32602,"message":"tool not found"}` для read-only MCP-инструмента.

Модель добавила `crates/agentgw/src/change_trace.rs`, но не зарегистрировала
MCP-инструмент, поэтому тест красный, а не «ложно красный». Evidence-вердикт
корректен; дефект не в наименовании теста, а в том, что стадия не сказала, какого
именно инструмента не хватает и какие доступны (задача 3.1 change'а
`long-run-grant-and-advisor-reachability`).

**Бюджет раундов остаётся вторым ограничителем:** обе руки исчерпали 32
раунда профиля (`no_progress`), уже после реальной работы/консультации.

**Advisor-механизм подтверждён ещё раз:** в журнале on-руки `model_request` и
`model_response` с `origin: advisor-write_test`, ответ получен (input 207 /
output 187), 401/journal gap нет.

**Учёт.** `baseline.py report`: `mixed = false` у обеих рук; `accepted = 0`,
`cost_per_accepted = null`; `total_credit` off = 4.11, on = 0.12 (provider
units), деньги unknown — currency/price version нет. Все failed/retry попытки
входят в когорту.

**Вывод.** Пара снова 0/2, но по двум новым причинам, обе стендовые:
1. evidence-тест с 0 найденных тестов (нужен отдельный typed refusal и
   согласование имени/пакета);
2. 32-раундовый бюджет профиля.
Area и advisor больше не блокеры. Следующий шаг — починить evidence-тест
(0 tests) и поднять/пересмотреть бюджет раундов, затем повторить пару.


## Поправка 2026-11-28 (после A-consult-06 и A-consult-07)

Причина исчерпания была названа неточно. Правда в том, что профиль **объявлял**
48 раундов, а воркер исполнял 32: `MAX_MODEL_ROUNDS = 32` был вторым, меньшим
потолком поверх пина профиля. Живой Run A-consult-06 записал это в отказе
(`rounds_limit = 32`, `rounds_reserved = 8`, `rounds_spent = 24`) при
`max_model_rounds = 48` в профиле `@2`.

То есть «32-раундовый бюджет профиля» из вывода выше — не бюджет профиля, а
потолок воркера. Потолок приведён к валидируемым `1..=128`; evidence —
`task-6-10-round-budget-ceiling-20261128.md` и
`task-6-10-advisor-pair-mro12-rerun4-20261127.md`. Остальное в этой записи
(A-consult-05, area-фикс, реальная консультация advisor, `accepted = 0`,
деньги unknown) верно и не меняется.

## Повтор проверок 2026-11-29

Автоматическая валидация этого MR была отменена перезапуском сервера: Kubernetes
Job исчез раньше результата, поэтому требуемые проверки остались `cancelled`.
Этот коммит перезапускает автопровалидацию на новом head, а acceptance REQ-MAR-012
проходит заново уже на нём. Содержание evidence выше не меняется.
