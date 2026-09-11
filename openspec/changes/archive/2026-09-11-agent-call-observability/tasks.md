## Правила исполнения

Изменение выполняется через Agent Run и MCP. Развилки, не решённые в design.md на момент
адопции, останавливают задачу, а не решаются внутри реализации.

| Сложность | Задача |
| --- | --- |
| высокая | Общий helper поверх `record_provenance` без метаданных трассировки спецификации + вызов из каждого MCP-инструмента с естественным `repo_id`, который сегодня не пишет в `agent_provenance` (весь список — в design.md Развилка 2 и в самом коде, `crates/agentgw/src/lib.rs`'s `#[tool_router] impl AgentGateway`), включая как read-, так и любые пока не залогированные write-инструменты. Реальные тесты: успешный read-вызов и неуспешный (ошибка/отказ) оба попадают в журнал, не требуя привязки к принятой задаче. |
| низкая | `web/src/locales/en.json`/`ru.json`: заголовки и описания (`agent_activity_page.actions.<action>.title`/`.description`) для каждого нового `action`-значения — без них список падает в generic-заглушку. |
| низкая | Сквозная проверка на `dogfood` через реальный MCP Agent Run: read-вызов и write-вызов в одном run'е оба видны в `AgentActivityPage`, каждый с содержательным заголовком. Зафиксировать через commit, MR, Activity. |

## Задачи

- [x] 1.1 Общий helper для read-провенанса + вызов из каждого репозиторно-привязанного MCP-инструмента, который сегодня не фиксируется; реальные тесты на успех и на отказ. — **claude-sonnet-5** (`crates/agentgw/src/lib.rs`: `AgentGateway::authorize_and_record` + `ToolCall<'a>`, ~34 вызывающих сайта переведены; `list_agent_activity`/`validate_proposed_change`/`approve_agent_run_policy` намеренно оставлены на обычном `authorize_tool` во избежание самоссылочного/двойного логирования; `apps/server/src/main.rs`: `read_only_mcp_tool_calls_are_recorded_on_success_and_on_denial`, `a_read_only_call_through_a_run_scoped_grant_appears_in_that_runs_own_timeline`)
- [x] 1.2 Заголовки/описания новых action-значений в `web/src/locales/en.json` и `ru.json`. — **claude-sonnet-5** (36 пар `agent_activity_page.actions.<tool>.title`/`.description`)
- [x] 1.3 Сквозная проверка на `dogfood`: read- и write-вызов одного run'а оба видны в интерфейсе. Зафиксировать через commit, MR, Activity. — **claude-sonnet-5** (реальный run: `list_capabilities` (read) + commit (write) через один и тот же грант, оба видны в таймлайне run'а; по пути найден и исправлен реальный пробел — read-вызовы не несли `agent_run_id`, попадали только в общий журнал репозитория, не в таймлайн своего run'а, — см. `cfb83dd9 fix(agentgw): link read-only tool calls to their own Agent Run`)
