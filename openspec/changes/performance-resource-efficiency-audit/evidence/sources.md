# Evidence — проверенные факты кода (P0.1)

Все ссылки на базовый commit `7610c7238` (master). Факты проверены чтением
исходного кода, а не взяты из документации (REQ-AWA-003).

| Факт | Позиция | Подтверждение |
|---|---|---|
| Один Kubernetes Job на попытку агента, не на вызов инструмента | `apps/agent-controller/src/lib.rs:1954-1970` | `job_manifest_with_recovery_context`: один контейнер, `restartPolicy: Never`, `imagePullPolicy: IfNotPresent` |
| Закреплённый image digest + `imagePullPolicy: IfNotPresent` | `apps/agent-controller/src/lib.rs:1961-1962` | `"image": spec.image_digest`, `"imagePullPolicy": "IfNotPresent"` |
| Локальные файловые операции и команды в workspace | `apps/agent-controller/src/lib.rs:1958` | volume `workspace`, `emptyDir`, mountPath `/workspace` |
| Собственный agent loop worker'а, несколько model/tool call | `apps/agent-controller/src/worker.rs` | цикл с `managed_model_turn_for`, события `started`/`checkout_completed`/`checkpoint_restored` |
| Checkpoint delta rel Git HEAD, не полный репозиторий | `apps/agent-controller/src/worker.rs:3238` (`checkpoint_changes`); `apps/server/src/agent_checkpoints.rs` | артефакты + манифест, `MAX_CHECKPOINT_BYTES 64 MiB`, `RETENTION_DAYS 30`, BlobStore |
| AgentRuntime SPI существует, не используется production | `crates/adapter-contracts` (`AgentRuntime`) | ADR-V2-004: трейт без реализации в production — долг |
| Context Fabric, Harness Token Economy, Agent Observability, Agent Work Continuity | `openspec/specs/agent-observability`, `agent-run-journal`, `harness-token-economy`, `agent-work-continuity` | принятые capability (REQ-AOBS-001…003, REQ-ARJ-001…006/009, REQ-HTE-001…003, REQ-AWC) |
| Освобождение среды при ожидании человека/зависимости/внешней операции | `apps/server/src/agent_runs.rs:87-84` | `waiting_external_operation`, run в `waiting_human` слота не держит |
| Модель: токены и coût self-отчёт хаверса | `apps/server/src/agent_runs.rs:56-66` | `input_tokens`, `output_tokens`, `reported_cost_micros`, `usage_source` |
| Run journal с полными раундами, usage, длительностью | `openspec/specs/agent-run-journal` REQ-ARJ-002 | журнал раундов, аргументы/результат/ошибка инструментов, усечение с отметкой |
| Маскирование секретов в журнале | `openspec/specs/agent-run-journal` REQ-ARJ-003 | маскирование на сервере, не доверяя worker'у |
| Атомарный claim задачи (CAS, 409 при двойном claim) | `apps/server/src/agent_tasks.rs:602-626` | `claim_task`, авторизация, `get_owned`, `claim` |
| Отложенный старт задачи (`start_not_before`) | `apps/server/src/agent_tasks.rs:563-564` | REQ-STS-002 |
| Запуск в `created` старше 24 ч не считается идущим | capability `agent-run-liveness` (REQ-SCR-001…002) | archived change `stale-created-runs` |
| Модель Gateway: admitted via model-core, ledger reservation, shadow/enforce | `apps/model-gateway/src/lib.rs`, `crates/model-core` | REQ-MGW-001…009; reservation до исходящего запроса; usage заменяет резерв |
| Один семафор на startup-обходы без весовой диагностики | `openspec/specs/operational-resource-efficiency` REQ-OPS-007 | общие `index_backfill_concurrency`, совокупный счётчик без весов |
| Idle-бюджет сервера после warm-up | `openspec/specs/operational-resource-efficiency` REQ-OPS-002 | ≤ 2 % одного логического CPU за 30 с в Linux dev-профиле |

Источник наблюдений не является доказательством проблемы: все факты выше —
отправная точка для измерений P0.2–P0.3, а не обоснование оптимизаций.
