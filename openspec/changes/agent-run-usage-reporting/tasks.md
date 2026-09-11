## Правила исполнения

Изменение выполняется через Agent Run и MCP. Развилки, не решённые в design.md на момент
адопции, останавливают задачу, а не решаются внутри реализации.

| Сложность | Задача |
| --- | --- |
| средняя | `crates/metadata::AgentRunRepository::transition` + MCP `transition_agent_run` + REST-аналог получают необязательные `input_tokens`/`output_tokens`/`reported_cost_micros`/`usage_source`, `COALESCE`-семантика; реальные тесты на сохранение и на не-затирание повторным переходом. |
| низкая | `web/src/pages/AgentActivityPage.tsx` показывает переданные usage-значения на детали run'а, когда они есть; `web/src/api.ts`, `locales/*.json`. |
| низкая | Сквозная проверка на `dogfood`: реальный переход с переданными usage-полями сохраняет и показывает их. Зафиксировать через commit, MR, Activity. |

## Задачи

- [ ] 1.1 `AgentRunRepository::transition` + `transition_agent_run` (MCP и REST) получают необязательные usage-поля с `COALESCE`-семантикой; реальные тесты.
- [ ] 1.2 Отображение переданного usage на детали run'а в `AgentActivityPage.tsx`.
- [ ] 1.3 Сквозная проверка на `dogfood` через реальный MCP-переход с usage-полями. Зафиксировать через commit, MR, Activity.
