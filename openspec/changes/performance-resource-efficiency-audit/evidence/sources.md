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

## Измерения, подтверждённые read-only диагностикой стенда (P0.1R)

Проверено через MCP на рабочем стенде (исторические Agent Runs, журнал,
чекпоинты). Не запускались новые production agent runs; конфигурация стенда не
менялась. Базовый commit `7610c7238`; organisation `0411f04d-b91e-424a-96b5-e390ba24dcee`;
репозиторий `b55623ed-10b1-414b-8985-3f8da06df039`.

| Факт | Метод проверки | Результат |
|---|---|---|
| `get_agent_run` возвращает started_at / finished_at / created_at / updated_at | `get_agent_run(repo_id, run_id=26002e7a-…)` | CONFIRMED — поля presenti, значения заполнены на историческом run'е (status=running, gateway_mode=shadow, model_id=gpt-6.2-sol) |
| `get_agent_run` возвращает input_tokens / output_tokens / reported_cost_micros / usage_source | `get_agent_run(...)` | CONFIRMED (частично) — поля existen; null до терминального статуса; self-отчёт хаверса |
| `get_agent_run_journal` API и структура_entries | `get_agent_run_journal(repo_id, run_id=…)` | SOURCE_EXISTS — API возвращает `entries`; пусто для running run (неterminal) |
| `list_agent_runs` исторические run'ы | `list_agent_runs(repo_id, limit=50)` | CONFIRMED — возвращает список run'ов с полной телеметрией |
| `list_checkpoints` API | `list_checkpoints(repo_id, run_id=…)` | SOURCE_EXISTS — API работает, возвращает чекпоинты run'а (пусто для running run) |
| `list_agent_profiles` по organization_id | `list_agent_profiles(organization_id=0411f04d-…)` | CONFIRMED — работает (вернул пустой список профилей) |
| `DispatchMode` enum (External/Managed/Mixed) на контроллере | `crates/agent-controller/src/lib.rs:1339` | CONFIRMED — флаг существует; полное поведение REQ-MAE-002 (System/репо выбор, приоритет узкой настройки) — не реализовано |
| Документ unbuilt-requirements.md (REQ-MAE-002/009) | webfetch github.com/anatse/eap@da37b711 | CONFIRMED — документ существует в публичном GitHub; отсутствует локально (архивная папка `2026-11-12-managed-agent-execution` не существует) |

Не подтверждено через MCP (нет stand access): K8s/cgroups метрики (CFS throttling,
image pull/unpack, checkout, фактические/резервные ресурсы), Model Gateway ledger
через прямой MCP-инструмент, Jenkins build/test. Эти источники помечены BLOCKED /
GAP в Measurement Availability Register (design.md §5.2).

