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

- [x] 1.1 Миграция `agent_run_path_policy` + `crates/metadata` repository/trait + юнит-тесты слоёв (repo → org → deployment → глобальное умолчание). — **claude-sonnet-5** (`db/changelogs/0102-agent-run-path-policy.sql`, `crates/metadata/src/agent_run_path_policy.rs`, 6 Postgres-тестов на трёхуровневое разрешение)
- [x] 1.2 Провести `repo_id` через `apply_agent_run_path_policy`/`create_agent_run`/`enforce_run_policy`; резолюция через новый репозиторий. — **claude-sonnet-5** (`crates/agentgw/src/lib.rs`; новый тест `a_repository_level_override_widens_the_allowlist_for_that_repository_only` + старый предшествующий тест оба зелёные)
- [x] 1.3 REST `GET/PUT/DELETE /repos/{id}/agent-run-path-policy` (Admin на запись) + интеграционные тесты. — **claude-sonnet-5** (`apps/server/src/agent_run_path_policy.rs`, реальный Postgres-тест на round-trip и отказ без admin)
- [x] 1.4 REST `GET /repos/{id}/agent-runs/policy-evaluations/pending` + интеграционный тест. — **claude-sonnet-5** (`apps/server/src/agent_runs.rs::list_pending_agent_run_policy_evaluations`, тест через реальный MCP-эскалационный поток)
- [x] 1.5 `web/src/api.ts`: новые типизированные функции для §1.3/1.4 и `approveAgentRunPolicy`. — **claude-sonnet-5** (`approveAgentRunPolicy`/`listPendingAgentRunPolicyEvaluations`/`get,setAgentRunPathPolicy`/`clearAgentRunPathPolicy`)
- [x] 1.6 `web/src/pages/RepoApprovalsPage.tsx` + кнопка «Одобрить» в `AgentActivityPage.tsx`. — **claude-sonnet-5** (новая страница + кнопка на активном блокирующем policy-элементе таймлайна run'а)
- [x] 1.7 Форма настройки репозиторной политики путей (эффективное значение + установка/сброс). — **claude-sonnet-5** (секция на `RepoSettingsPage.tsx`: эффективные glob'ы + источник, редактируемый список, Save/Reset)
- [x] 1.8 Сквозная проверка на `dogfood` через реальный MCP Agent Run: репозиторное переопределение пропускает ранее отклонённый `Makefile`/`deny.toml`; одобрение из интерфейса разблокирует повтор действия. Зафиксировать через commit, MR, Activity. — **claude-sonnet-5** (живой прогон на `dogfood`: запись в `Makefile` дважды получила `deny`, после установки репозиторного переопределения через реальную страницу настроек — прошла; эскалированная запись в `src/auth/**` одобрена через реальную кнопку `RepoApprovalsPage`/`AgentActivityPage` — `token_kind: "human"` на итоговой записи таймлайна, отдельно от `token_kind: "agent"`; по пути найдены и исправлены два реальных, не связанных с самой фичей пробела — непримененная миграция `0102` на живой БД и отсутствие Owner/Maintainer-биндинга у оператора на орге `unclaimed`, подтверждено что второй пробел был и у уже давно существующего `branch_protection`)
