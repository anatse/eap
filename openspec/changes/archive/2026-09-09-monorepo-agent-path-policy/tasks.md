## Правила исполнения

Изменение выполняется через Agent Run и MCP. Для каждой задачи используется
предпочтительная модель из таблицы; ручной bootstrap допускается только для
устранения блокирующей ошибки самого control plane и должен быть отражён в
Agent Activity.

| Сложность | Предпочтительная модель | Задача |
| --- | --- | --- |
| средняя | GPT-5.6-terra | Вынести allowlist путей Agent Run в конфигурацию и применить его при создании и проверке запуска. |
| средняя | GPT-5.6-terra | Добавить тесты для монорепозиторных путей, отказа вне allowlist и сохранения HIGH-risk gate. |
| низкая | GPT-5.6-luna | Документировать параметр конфигурации и проверить его загрузку в dev/pilot профилях. |

## Задачи

- [x] 1.1 Добавить конфигурационный параметр `APP_AGENT_RUN_ALLOWED_PATH_GLOBS` и безопасную валидацию. — **claude-sonnet-5** (уже существовал в коде: `apps/server/src/config.rs:249`, дефолт `**/src/**,**/tests/**`, юнит-тесты на дефолт и переопределение через env; проверено и зафиксировано через реальный Agent Run без нового кода)
- [x] 1.2 Использовать единый allowlist в baseline decision и action policy evaluation. — **claude-sonnet-5** (уже существовал: `crates/agentgw/src/lib.rs` `apply_agent_run_path_policy` применяется и в baseline decision при `create_agent_run`, и в `enforce_run_policy` — один и тот же источник, расхождение невозможно; проверено через реальный Agent Run без нового кода)
- [x] 1.3 Покрыть реальным или интеграционным тестом путь `apps/server/src/**` и отказ для `docs/**`. — **claude-sonnet-5** (новый тест `a_monorepo_src_path_is_allowed_and_a_path_outside_every_glob_is_denied`, `apps/server/src/main.rs`, через реальный MCP `propose_file_change`)
- [x] 1.4 Проверить, что HIGH-risk решение по-прежнему не получает запись и требует human approval. — **claude-sonnet-5** (уже покрыто существующим `mcp_agent_run_human_gate_requires_human_approval_and_resumes_afterward`, независимо от path-policy allowlist; проверено и зафиксировано через реальный Agent Run без нового теста)
- [x] 1.5 Зафиксировать результат через MCP Agent Run, commit, MR и Activity. — **claude-sonnet-5** (эта запись; все задачи 1.1–1.5 проведены через реальные Agent Run/MCP, коммит `539f6bb5`, MR открыт через `open_change_set`)
