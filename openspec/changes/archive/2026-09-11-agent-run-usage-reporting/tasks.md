## Правила исполнения

Изменение выполняется через Agent Run и MCP. Развилки, не решённые в design.md на момент
адопции, останавливают задачу, а не решаются внутри реализации.

| Сложность | Задача |
| --- | --- |
| средняя | `crates/metadata::AgentRunRepository::transition` + MCP `transition_agent_run` + REST-аналог получают необязательные `input_tokens`/`output_tokens`/`reported_cost_micros`/`usage_source`, `COALESCE`-семантика; реальные тесты на сохранение и на не-затирание повторным переходом. |
| низкая | `web/src/pages/AgentActivityPage.tsx` показывает переданные usage-значения на детали run'а, когда они есть; `web/src/api.ts`, `locales/*.json`. |
| низкая | Сквозная проверка на `dogfood`: реальный переход с переданными usage-полями сохраняет и показывает их. Зафиксировать через commit, MR, Activity. |

## Задачи

- [x] 1.1 `AgentRunRepository::transition` + `transition_agent_run` (MCP и REST) получают необязательные usage-поля с `COALESCE`-семантикой; реальные тесты. — **claude-sonnet-5** (`crates/metadata/src/agent_run.rs`: `AgentRunUsageReport`, `COALESCE`-семантика в `transition`; `crates/agentgw/src/lib.rs`: `TransitionAgentRunParams`; `apps/server/src/agent_runs.rs`: `TransitionAgentRunRequest`; тесты `postgres_run_lifecycle_round_trips_and_enforces_owner`, `a_later_transition_without_usage_does_not_erase_an_earlier_reported_value`)
- [x] 1.2 Отображение переданного usage на детали run'а в `AgentActivityPage.tsx`. — **claude-sonnet-5** (секция usage в `RunDetail`, показывается только когда есть хотя бы одно поле; 5 новых ключей `agent_activity_page.usage_*` в `locales/en.json`/`ru.json`)
- [x] 1.3 Сквозная проверка на `dogfood` через реальный MCP-переход с usage-полями. Зафиксировать через commit, MR, Activity. — **claude-sonnet-5** (реальный `transition_agent_run` через run-scoped грант напрямую по MCP-протоколу: `input_tokens=18234`, `output_tokens=4211`, `reported_cost_micros=152300`, `usage_source="claude-code-cli"`; подтверждено круговым обходом через `get_agent_run`; MR `0bfb20f4-3382-4617-a379-5a97462aef2d`, решение `c09da12a-8080-4dc5-8367-9601ce92e9f5`)
