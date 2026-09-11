## Правила исполнения

Изменение выполняется через Agent Run и MCP. Развилки, не решённые в design.md на момент
адопции, останавливают задачу, а не решаются внутри реализации.

| Сложность | Задача |
| --- | --- |
| средняя | Миграция + `crates/metadata::agent_run_path_policy` (таблица, trait, Postgres-реализация, `resolve_for` с трёхуровневым разрешением, юнит-тесты слоёв). |
| средняя | Провести `repo_id` через `apply_agent_run_path_policy`/`create_agent_run`/`enforce_run_policy` (`crates/agentgw/src/lib.rs`) — резолюция через новый репозиторий вместо единственного глобального `AgentRunPathPolicyConfig`. |
| средняя | REST: `GET/PUT/DELETE /repos/{id}/agent-run-path-policy` (`Action::Admin` на запись, `Action::Read` на чтение), реальные интеграционные тесты. |
| низкая | REST: `GET /repos/{id}/agent-runs/policy-evaluations/pending` (только неодобренные `human_gate`/`escalate`), реальный интеграционный тест. |
| средняя | `web/src/api.ts`: `approveAgentRunPolicy`, `listPendingAgentRunPolicyEvaluations`, `get/set/clearAgentRunPathPolicy`. |
| средняя | `web/src/pages/RepoApprovalsPage.tsx` (новая) + кнопка «Одобрить» в `AgentActivityPage.tsx`'s таймлайне. |
| низкая | Небольшая форма настройки репозиторной политики путей (эффективное значение, откуда оно резолвится, установка/сброс). |
| низкая | Сквозная проверка на `dogfood`: репозиторное переопределение пропускает `propose_file_change` на `Makefile` без перезапуска сервера; одобрение из интерфейса разблокирует повтор действия. |

## Задачи

- [ ] 1.1 Миграция `agent_run_path_policy` + `crates/metadata` repository/trait + юнит-тесты слоёв (repo → org → deployment → глобальное умолчание).
- [ ] 1.2 Провести `repo_id` через `apply_agent_run_path_policy`/`create_agent_run`/`enforce_run_policy`; резолюция через новый репозиторий.
- [ ] 1.3 REST `GET/PUT/DELETE /repos/{id}/agent-run-path-policy` (Admin на запись) + интеграционные тесты.
- [ ] 1.4 REST `GET /repos/{id}/agent-runs/policy-evaluations/pending` + интеграционный тест.
- [ ] 1.5 `web/src/api.ts`: новые типизированные функции для §1.3/1.4 и `approveAgentRunPolicy`.
- [ ] 1.6 `web/src/pages/RepoApprovalsPage.tsx` + кнопка «Одобрить» в `AgentActivityPage.tsx`.
- [ ] 1.7 Форма настройки репозиторной политики путей (эффективное значение + установка/сброс).
- [ ] 1.8 Сквозная проверка на `dogfood` через реальный MCP Agent Run: репозиторное переопределение пропускает ранее отклонённый `Makefile`/`deny.toml`; одобрение из интерфейса разблокирует повтор действия. Зафиксировать через commit, MR, Activity.
