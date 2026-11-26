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

## Состояние

Протокол закоммичен до запросов; результаты добавляются после обеих рук.
