# 6.10 — парная advisor-проба A-consult-01

Регистрация **до** model requests, 2026-11-26. Task
`eba3b05c-fb03-4af3-be09-36ee2d2e4898`, операторский Run
`ce6ba46c-92a8-45c1-9ebc-3aae616ffaf9`. Требование REQ-MAR-010.

## Фактор

Единственное различие рук — **наличие реальной stage-консультации advisor**:

| Рука | Profile | advisor_deployment | consultations | deployment | image |
|---|---|---|---|---|---|
| control | `ab-advisor-off@1` | — | 0 | `ab-flash-compiled` v17 (`context_mode=compiled`) | `f20080e2…` |
| on | `ab-advisor-on@1` | `deepseek-v4-pro` | 1 | тот же | тот же |

Оба profile — один и тот же образ и модель coding-руки; context_mode, task text,
лимиты (32 rounds / 256 calls), sandbox и модель совпадают. Advisor — только
через настоящий stage consultation (REQ-ACI-016), не через Explore с ролью в
prompt.

## Задача и pins

- Sandbox `e0c4f045-6f1b-4824-b8c0-2ae12cb0315c`, база `0648873e…`,
  задача `mar69` из `sets/v1.task-texts.json`.
- `tool_commit` `cd4ad2a52`, модель `deepseek-v4.1-flash-1017`, advisor-модель
  `deepseek-v4-pro-0813`.
- Маркеры `dbm-a01off`, `dbm-a01on`; один слот на руку, сначала control, затем on.

## Rubric до запуска

Accepted=1 для руки только при: цепочка терминальна и последняя попытка
`completed` с опубликованным commit; `evaluate.sh` на result sha даёт `success`;
result происходит от базы и не содержит reference merge; report не `mixed`;
в диффе нет расширения grant/identity.

Для руки **on** дополнительно: в журнале/цепочке есть минимум одна реальная
advisor-консультация с receipt её deployment (id/модель advisor), а не только
поле профиля. Если консультации нет, on-рука не считается проверенной, даже при
accepted=1.

## Учёт

Все запросы, включая advisor, входят в когорту: requests, input/output, cache,
latency, provider units; деньги unknown без currency/price version. При
accepted=0 cost per accepted не вычисляется. Автоматические retry входят в
когорту.

## Результаты

| Рука | Задача / Runs | Requests (main + advisor) | Input / output | Cache read | Active latency | Outcome | MR | Accepted |
|---|---|---|---:|---:|---:|---|---|---:|
| control (`ab-advisor-off`) | `566ea30d…` / `f0b8f2d6-…` | 32 + 0 | 1,528,988 / 45,532 | 1,457,536 | 731.9 s | completed, MR `bf144ad9`; `evaluate.sh` fail | `9aabd29a` | 0 |
| on (`ab-advisor-on`), попытка 1 | `d98d4df4…` / `71b53930-…` | 19 + 1 | 741,841 + 406 / 14,982 + 1,149 | 684,800 | 339.7 + 29.3 s | failed: `plan_invalid` (`crates/metadata/src/agent_run.rs`) | — | 0 |
| on, попытка 2 | то же / `ba0e5cc9-…` | 20 + 1 | 830,741 + 426 / 22,444 + 2,010 | 695,552 | 368.9 + 48.7 s | failed: `needs_decomposition` | — | 0 |
| Cohort | — | 73 | 3,102,402 / 86,117 | 2,837,888 | 1,518.5 s | 2 MR-less failures + 1 MR | 1 | **0 из 2** |

**Advisor-консультация реальна.** В Run `71b53930` есть запрос seq 84 и ответ
seq 85 с `origin: advisor-plan`, `completion_tokens: 1149` (из них 917
reasoning), `prompt_tokens: 406`, cache 0; в Run `ba0e5cc9` — ещё одна
консультация (426/2010, 48.7 s). То есть on-рука проверена не профилем, а
фактическими запросами к `deepseek-v4-pro-0813`.

**Первый on-Run был invalid.** Run `0e179af6` стартовал, когда deployment
`deepseek-v4-pro` был `enabled`, но не `ready`; controller не передал
`AGENT_WORKER_ADVISOR_*`, консультации не было. После `verify` (model_listed,
streaming, tool_call — все зелёные) advisor стал ready, и пара перезапущена с
маркером `dbm-a01on2`. Прогон `0e179af6` в данные не входит.

**Control** дал MR `bf144ad9` (draft `9aabd29a`), но `evaluate.sh` — fail на
сборке reference-теста: `cannot find function provider_usage_receipt in crate
model_core`. Это та же привязка теста `mar69` к внутреннему helper'у
reference-решения, что и в C-context-05; accepted 0.

## Вывод

- Advisor как платформенный примитив работает: консультация вызывается на
  стадии `plan`, идёт под ключом advisor-deployment и попадает в историю
  исполнителя; failed attempts используют ту же квоту.
- Пара дала **0 из 2**: advisor не улучшил результат на `mar69` (обе попытки on
  упали на плане/декомпозиции), control дошёл до MR, но не прошёл reference-тест.
- Деньги unknown: у advisor-запросов нет currency/price version; `total_credit`
  отсутствует, cost per accepted при accepted=0 не вычисляется.

## Ограничения

- Один слот на руку; вывод не статистический.
- Advisor-модель (`deepseek-v4-pro-0813`) дороже coding-модели, но в деньгах не
  измерена.
- Тест `mar69` остаётся сцеплён с именем helper'а reference-решения.
