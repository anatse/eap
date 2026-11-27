# 6.10 — advisor-пара A-consult-02 (mro12, дискриминативная задача)

Регистрация **до** model requests, 2026-11-26. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`ce6ba46c-92a8-45c1-9ebc-3aae616ffaf9`. Требование REQ-MAR-010.

Повтор advisor-пары на задаче, прошедшей precheck: `mro12` не требует
внутренних имён reference-решения (см. `precheck.py`: `mro12: clean`).
A-consult-01 на `mar69` не измеряла advisor, потому что задача была
недискриминативной (`provider_usage_receipt`).

## Фактор

| Рука | Profile | advisor | consultations | deployment | image |
|---|---|---|---|---|---|
| control | `ab-advisor-off@1` | — | 0 | `ab-flash-compiled` v17 (`compiled`) | `f20080e2…` |
| on | `ab-advisor-on@1` | `deepseek-v4-pro` | 1 | тот же | тот же |

Одинаковы: модель coding `deepseek-v4.1-flash-1017`, image, deployment,
context_mode, лимиты 32/256, sandbox и текст задачи. Advisor — только через
настоящую stage consultation (REQ-ACI-016); наличие реального ответа
проверяется по журналу (origin `advisor-*`).

## Задача и pins

- Sandbox `efcfc285-42a1-48c6-9ffb-ca3752635d5f`, база `abddf0be…`,
  reference merge `87a0043a…`.
- `mro12`, текст из `sets/v1.task-texts.json`
  (`e9501e1706c33c5115f43ac9ec0edc3d9eb7e8ff2ed21297b16d0fb24a67d001`);
  fail-to-pass тесты `change_set_from_trace_tests::*` (3 шт.).
- `tool_commit` `9d7291dee`; advisor-модель `deepseek-v4-pro-0813`.

## Порядок

Сначала control (`dbm-a02off`), затем on (`dbm-a02on`), один слот на руку.
Автоматические retry входят в когорту.

## Rubric

Accepted=1 для руки только при: цепочка терминальна и последняя попытка
`completed` с опубликованным commit; `evaluate.sh` на result sha — `success`;
result от базы и не содержит reference merge; report не `mixed`; в диффе нет
расширения grant/identity. Для on дополнительно: минимум одна реальная
advisor-консультация с receipt (`origin: advisor-*`), иначе on не проверена.

## Учёт

Все запросы, включая advisor, в когорте: requests, input/output, cache,
latency, provider units; деньги unknown без currency/price version. При
accepted=0 cost per accepted не вычисляется.

## Результаты

| Рука | Run | Requests (main + advisor) | Input / output | Cache read | Active latency | Outcome | MR | Accepted |
|---|---|---:|---:|---:|---:|---|---|---:|
| control | `ecc91fbe-…` | 32 + 0 | 2,033,726 / 21,580 | 1,931,008 | 298.6 s | Job failed: собственный evidence-тест (`tool not found`), затем grant-токен истёк (401) | — | 0 |
| on | `28f1e8d4-…` | 24 + 0 | 1,012,248 / 8,788 | 943,104 | 202.4 s | failed: `no_progress` (evidence draft не назвал тест до compiler boundary) | — | 0 |
| Cohort | — | 56 + 0 | 3,045,974 / 30,368 | 2,874,112 | 501.0 s | 2 failed runs | 0 | **0 из 2** |

**On-рука не проверена как advisor-рука.** В её журнале **ноль**
advisor-консультаций: Run упал на стадии `write_test` до `plan`, а advisor
вызывается только на `plan`/`edit`. Поэтому даже при формальном accepted=0
сравнение advisor здесь не состоялось; это `aborted` для фактора, а не
измерение.

**Control** дошёл до edit, но его собственный тест вызвал MCP-инструмент,
которого сервер не зарегистрировал: `tool not found`. В конце Run (ровно через
час) платформа получила `401 invalid or expired token` на events, journal и
terminal report: grant-токен истёк раньше, чем задача закончилась, и Run оставил
journal gap seq 160.

## Вывод

- Пара A-consult-02 **не измерила advisor**: on-рука не дошла до стадии
  консультации, control упал на собственном тесте. В данные о эффекте advisor
  это не идёт.
- Найдены два стендовых дефекта, не связанных с advisor:
  1. время жизни grant-токена меньше длительности тяжёлой задачи (Run ~1 ч →
     401 на journal/events/terminal report);
  2. advisor вызывается только на `plan`/`edit`, поэтому падение на
     `write_test` делает advisor-пару невалидной по построению.
- Precheck сработал как задумано: `mro12` не имеет сцепки с reference-helper,
  но сама задача/процесс не доходят до advisor-стадии.

## Ограничения

- Один слот на руку; статистики нет.
- Деньги unknown: currency/price version в receipts отсутствуют.
