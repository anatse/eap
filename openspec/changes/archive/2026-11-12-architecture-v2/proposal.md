# Architecture v2: Enterprise Agentic Engineering Platform

## Why

Пользователь поставил 2026-10-15 задачу глубокой ревизии архитектуры. Нужно
проверить гипотезу: Git остаётся source of truth, но перестаёт быть центральным
объектом AI Engineering Platform. Анализ кода показал, что Git hosting уже
является «листом» (`ARCHITECTURE.md:25`), а над репозиторием уже есть System,
`spec_change` → `repository_change` 1:N (`ARCHITECTURE.md:1278`) и multi-repo
workspace. Настоящий центр — `repo_id` как обязательная область действия
каждой агентской сущности:

- `AgentRun.repo_id` (`crates/metadata/src/agent_run.rs:112`);
- `AgentTask.repo_id` — плоская очередь одного репозитория
  (`crates/metadata/src/agent_task.rs:1-10`, `:129`);
- `ContextPack.repo_id` (`crates/metadata/src/context_pack.rs:14`);
- `HarnessInvocation` с одним репозиторием (`crates/adapter-contracts/src/lib.rs:31`);
- продуктовый процесс «связан ровно с одним repo/change»
  (`openspec/changes/ai-product-lifecycle-workbench/design.md:31`).

Вторая проблема: принятые SPI не используются. У `AgentHarnessAdapter`
(`crates/adapter-contracts/src/lib.rs:116`, решение M5-B) нет реализаций; у
`ModelAdapter` (`crates/adapter-contracts/src/openai_compatible.rs:282`) нет
вызовов. Worker ходит к провайдеру своим клиентом с ключом провайдера
(`apps/agent-controller/src/worker.rs:733-739`), поэтому квоты и запрет
egress сейчас кооперативны. Это критично для закрытого контура.

## What changes

Change предлагает целевую архитектуру v2 и план трансформации — не
реализацию. Содержание — `design.md`:

- вердикт по гипотезе и оценка текущей системы с привязкой к коду;
- planes, bounded contexts, 4 deployable'а вместо 18 сервисов;
- domain model (EngineeringChange, WorkGraph, WorkPackage, Evidence,
  LifecycleInstance, AgentDefinition, ContextPackage и др.) с границами агрегатов
  и соответствием существующим таблицам;
- Model Gateway, AgentRuntime SPI, Context Compiler, Knowledge и Execution
  Fabric, xDLC как эволюция product_process, Evidence Graph;
- security (trust zones, agent identity, угрозы), observability, storage,
  integration и event model, deployment;
- KEEP / REFACTOR / REPLACE / REMOVE по существующим компонентам;
- миграция без rewrite и roadmap из 10 фаз (Ф0–Ф9) с exit criteria;
- 17 ADR, которые нужно оформить, и 12 решений пользователя (`AV2-D1…D12`),
  принятых 2026-10-15 (`design.md`, раздел 27; разбор Rig — раздел 9.2a).

Дельт спецификаций нет (`skip_specs: true`): нормативные требования появятся
в отдельных change'ах каждой фазы после решений пользователя.

## Impact

- Capability не меняются этим change'ом. Будущие фазы затронут
  `agent-native-sdd`, `agent-execution-policy`, `agent-coding-iteration`,
  `agent-runtime-images`, `agent-run-journal`, `model-catalog-lifecycle`,
  `repository-build-tasks`, а также change'ы `ai-product-lifecycle-workbench`
  (снятие D3), `model-deployment-token-budget` (исполнение квоты на gateway),
  `agent-profiles-and-access` (AgentDefinition), `durable-validation-runtime`
  (Evidence).
- Код будущих фаз: `crates/metadata` (разделение по контекстам),
  `crates/adapter-contracts`, `apps/agent-controller`, `crates/agentgw`,
  `crates/intelligence`, `crates/search`, `apps/server`; новый deployable
  `model-gateway`.
- Документы: после решений пользователя — обновление `ARCHITECTURE.md`
  (§2, §4.13, §4.15, §8) и `openspec/project.md`.
- Зависимость: не блокирует текущий MVP-путь. По решению AV2-D7 (2026-10-15)
  Ф0 идёт параллельно с закрытием MVP, Ф1–Ф2 — после приёмки
  `ai-product-lifecycle-workbench` 5.1.
