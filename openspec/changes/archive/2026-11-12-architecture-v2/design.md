# Architecture v2: от Git-centric agent platform к Enterprise Agentic Engineering Platform

Статус: **направление принято пользователем 2026-10-15** (решения
`AV2-D1…D12` — раздел 27). Документ — направление и план трансформации;
нормативные требования появятся в отдельных change'ах каждой фазы. Принятое
направление не означает принятых требований: каждая фаза проходит свой
proposal, ревью и adoption.

Базовая точка анализа: ветка `master` на коммите `898bb0349` (2026-10-15).
Метки достоверности: **[код]** — прочитано в коде с ссылкой `path:line`;
**[прогон]** — проверено запуском (в этом документе таких утверждений нет,
поэтому фазы начинаются со spike'ов); **[гипотеза]** — по документации или
опыту, требует проверки.

---

## 1. Executive Summary

**Вердикт по исходной гипотезе: подтверждена с поправкой.** Git должен
остаться source of truth для кода, спецификаций и конфигурации и перестать
быть центром платформы. Но Git как продукт (хостинг, transport, review) уже
не является архитектурным центром этой системы: `ARCHITECTURE.md` с первого
дня делает git-движок «листом» (`ARCHITECTURE.md:25`), а над репозиторием уже
есть System, `spec_change` с отношением 1:N к `repository_change`
(`ARCHITECTURE.md:1278`), multi-repo workspace (`agent_workspace_repository`),
DAG задач (`agent_task_dependency`) и продуктовый процесс
(`product_process_execution`).

**Настоящий центр системы — `repo_id` как универсальный ключ области действия.**
Его несут все агентские сущности:

- `AgentRun.repo_id` — обязательное поле (`crates/metadata/src/agent_run.rs:112`);
- `AgentTask.repo_id` — плоская очередь задач в одном репозитории
  (`crates/metadata/src/agent_task.rs:1-10`, `:129`);
- `ContextPack.repo_id` + один `source_sha` (`crates/metadata/src/context_pack.rs:14`);
- `HarnessInvocation` — ровно один `ProviderRepository`
  (`crates/adapter-contracts/src/lib.rs:31`);
- запуск продуктового процесса «связан ровно с одним repo/change»
  (`openspec/changes/ai-product-lifecycle-workbench/design.md:31`, D3);
- grant агента — репозиторный (`create_agent_run` требует `repo_id`).

Поэтому задача v2 — не «убрать Git из центра», а **заменить `repo_id` на
`EngineeringChange` + `WorkPackage` как область действия агента, контекста,
полномочий, процесса и доказательств**. Repository становится ресурсом,
который WorkPackage читает и меняет.

**Вторая системная проблема: SPI объявлены, но не используются.** Это
опаснее Git-центричности. Платформа выглядит заменяемой, а на деле привязана
к одному способу исполнения:

| SPI | Где объявлен | Реализаций / вызовов вне своего crate |
|---|---|---|
| `AgentHarnessAdapter` (принят как M5-B) | `crates/adapter-contracts/src/lib.rs:116` | 0 |
| `ModelAdapter` / `OpenAiCompatibleModelAdapter` | `crates/adapter-contracts/src/openai_compatible.rs:282` | 0 вызовов |
| `GitProviderAdapter` | `crates/adapter-contracts/src/lib.rs:109` | 0 |
| `InferenceProvider` (`ARCHITECTURE.md:1201`) | — | 0 |
| `ObservabilityAdapter` | `crates/adapter-contracts/src/observability.rs` | 0 в production: единственная реализация — тестовый double (`observability.rs:148`), вызовов вне crate нет (проверено при оформлении ADR-V2-004) |

Worker ходит к провайдеру модели собственным `reqwest`-клиентом и сам несёт
API-ключ (`apps/agent-controller/src/worker.rs:733-739` на `898bb0349`); там же
жёстко зашит `max_tokens` (на `1194190a0` — `worker.rs:876`), хотя решение 3
change'а `model-deployment-token-budget` требует настройки
`output_cap_parameter`. Spike 2.1 подтвердил это прогоном
(`evidence/2.1-output-cap.md`).
Отсюда главный практический вывод для закрытого контура: **квоты, маршрутизация
и запрет egress сейчас кооперативны.** Их соблюдает код worker'а, а не
инфраструктура.

**Рекомендация.** Делать не rewrite, а эволюцию за 9 фаз. Первые три дают
основную ценность и малы по объёму:

1. **Model Gateway** как единственный egress к моделям: ключи провайдеров есть
   только у него, а quota и ledger, которые уже существуют, исполняются на нём.
2. **EngineeringChange** как обобщение существующего `spec_change` (не новая
   параллельная сущность) и снятие `repo_id NOT NULL` с run/task/context/process.
3. **Evidence Graph** как объединение уже существующих check runs, validation
   execution, Dev verification и provenance, а xDLC — как обобщение уже
   существующего `product_process`.

Не строить сейчас: multi-agent «чат агентов», A2A, отдельную векторную БД,
отдельную графовую БД, ML training, автономные production-изменения. Каждое
из этих решений имеет триггер пересмотра (раздел 34).

**Стратегический актив платформы** — не модель, не Rig, не MCP и не vector DB,
а связка **EngineeringChange Graph + Evidence Graph + xDLC definitions +
Engineering Memory**. Значительная её часть уже есть в схеме (≈130 таблиц,
см. раздел 2), но она разорвана по `repo_id`.

---

## 2. Current Architecture Assessment

### 2.1 Что есть фактически

Объём: ≈165 тыс. строк Rust и ≈27 тыс. строк TypeScript, 204 миграции,
≈130 таблиц в одном Postgres. Крупнейшие единицы:

| Единица | Строк | Роль |
|---|---|---|
| `apps/server` | 67 792 | composition root: REST, git HTTP/SSH, indexers, scheduler'ы, model catalog, product process |
| `crates/metadata` | 21 775 | все репозитории данных всех доменов в одном crate |
| `apps/agent-controller` | 19 181 | managed controller + worker (собственный agent loop, `worker.rs` ≈6 тыс.) |
| `crates/agentgw` | 17 333 | MCP-сервер, 102 инструмента (`#[tool(`) |
| `crates/spec` | 7 454 | OpenSpec парсер, change/task graph, product process definition |
| `crates/git` | 7 051 | git binary transport + gitoxide plumbing |
| `crates/architecture` | 6 255 | C4-модель, conformance |

Deployables: `server` (N реплик), опциональный `agent-controller`
(M1-B, `openspec/changes/managed-agent-execution/design.md:3`),
worker как Kubernetes Job (M3-B), `web`.

### 2.2 Что уже является зачатком v2

| Понятие v2 | Существующий зачаток | Ограничение |
|---|---|---|
| EngineeringChange | `spec_change` + `repository_change` (1:N), System (`ARCHITECTURE.md:1270-1278`) | задачи, run'ы, контекст и процесс всё равно ключуются по `repo_id` |
| WorkGraph | `agent_task` + `agent_task_dependency`, `spec_execution_plan` | задача принадлежит одному репозиторию; нет input/output контракта пакета |
| Multi-repo change set | `agent_workspace` + `agent_workspace_repository`, `open_change_set` (`crates/agentgw/src/tools/spec_change.rs:59`) | только для координированного spec-change; ad-hoc непригоден |
| LifecycleDefinition / xDLC | `openspec/processes/<slug>.yaml`, `crates/spec/src/product_process.rs`, D1–D23 | один repo/change (D3); конечный реестр adapters (D4) — это плюс |
| LifecycleInstance | `product_process_execution`, `..._stage_visit`, `..._phase_invocation` | посещения durable — хорошо; скоуп — репозиторий |
| Evidence | `mr_status_check`, `validation_execution`, `dev_verification_session`, `agent_provenance`, `crates/agent-controller/src/evidence.rs` | разрозненные таблицы, нет единого графа и вопроса «почему разрешено» |
| AgentDefinition | catalog `Profile` с неизменяемыми версиями (`crates/metadata/src/model_catalog.rs:1-6`), `Skillset`, `Image`, `Process` | нет lifecycle `candidate → approved`, нет eval gate |
| Model Platform | catalog `Provider`/`Deployment`, admission/ledger квоты, breaker | нет gateway: ключ выдаётся worker'у |
| Context Compiler | `context_pack` — immutable, content-addressed (`context_pack.rs:1`) | один репозиторий, нет бюджета и политики отбора |
| Knowledge | tantivy, pgvector (`vector(384)`, HNSW), code chunks, decision records, rationale graph | индексаторы живут в процессе server; нет ingestion pipeline как сервиса |
| Agent identity | agent principal, capability-scoped short-lived grant, risk policy, path policy, action budget | grant скоупится репозиторием |
| Agent runtime | собственный loop в `worker.rs`, explore/propose/plan/edit/advisor | `AgentHarnessAdapter` не реализован; loop прибит к worker'у |
| Execution | managed controller → k8s Job, Kata по классу изоляции (M4-B), validation Job | один тип цели: k8s Job; workstation-исполнение — только как внешний MCP-клиент |
| Observability | agent run journal, task history, `mcp_audit`, OTLP в OpenObserve | нет единого causal trace run → model call → tool → evidence |

### 2.3 Сильные стороны, которые надо сохранить

- Ячейка «Git — лист» соблюдается компилятором: `git → auth/metadata` запрещены
  (`ARCHITECTURE.md:641`).
- Принцип «propose-not-merge»: в MCP нет инструмента merge.
- Durable identity и идемпотентность уже применены там, где это критично:
  deployment ledger, conversation events, managed intents, external operations.
- Отказ от fallback при отсутствии Kata (M4-B): изоляция не снижается молча.
- Дисциплина доказательств (`IMPLEMENTATION_PRINCIPLES.md` §4, §4b).
- Spec-driven development с проекцией Git → Postgres и стабильными REQ-ID.

---

## 3. Architectural Problems

**P1. `repo_id` как универсальная область действия.** Факты в разделе 1.
Следствие: change, затрагивающий backend, frontend, Helm и Terraform в четырёх
репозиториях, сегодня — это четыре несвязанных run'а, четыре контекста и
четыре grant'а. Связь между ними существует только в `spec_change`. Агент не
может получить один согласованный контекст на весь change, а политика не
может сказать «этому агенту в рамках этого change можно X в репозитории A и Y
в репозитории B».

**P2. Объявленные, но мёртвые SPI.** `AgentHarnessAdapter`, `ModelAdapter`,
`GitProviderAdapter` и `InferenceProvider` не имеют реализаций. Есть две копии
OpenAI-клиента: `adapter-contracts/src/openai_compatible.rs` (не вызывается) и
ручной в `worker.rs` и `apps/server/src/model_verify.rs` (общий только
декодер `openai_stream.rs`). Замена framework или провайдера сегодня означает
правку worker'а, а не адаптера.

**P3. Модели вызываются без gateway.** Ключ провайдера уходит в Job worker'а.
Квота резервируется на сервере, но сам вызов делает worker, поэтому
скомпрометированный или ошибочный worker может обойти квоту, маршрутизацию и
классификацию данных. В air-gapped контуре это ещё и неуправляемый egress.

**P4. Процесс прибит к одному репозиторию.** D3 workbench'а прямо ограничивает
execution одним repo/change. xDLC организации (Secure SDLC, Release lifecycle)
по природе охватывает несколько репозиториев и неделимые артефакты (Helm,
Terraform, схемы Kafka).

**P5. Нет единого Evidence Graph.** Ответ на вопрос «почему этот релиз
разрешён» сейчас собирается из 6+ таблиц и журналов, а часть связей
восстанавливается только по времени. Переход стадии процесса проверяет
условия из «конечного реестра состояния объектов» (D4), но доказательство
перехода не хранится как отдельный неизменяемый объект.

**P6. Тяжёлая AI-работа в процессе control plane.** Эмбеддинги (ONNX через
`fastembed`), индексаторы и tantivy (`search_index_dir` — локальный каталог
узла, `apps/server/src/config.rs:506`) живут в `apps/server`. CPU-инференс
конкурирует с API за ядра, а локальный индекс делает реплики server не вполне
одинаковыми.

**P7. Монолитный слой данных.** `crates/metadata` (21,8 тыс. строк) держит
репозитории данных всех доменов. Границы bounded context в коде не
видны; любой сервис может прочитать любую таблицу. Это главное препятствие
для будущего выноса Model Gateway, Knowledge и Evidence в отдельные
deployables.

**P8. Поверхность MCP разрастается.** 102 инструмента в одном сервере. Каждый
агент видит большой каталог, растёт стоимость контекста, а изменение
одного инструмента требует golden-перегенерации всей поверхности. Skill cards
(`crates/agentgw/src/tool_skills.rs`) — правильное начало, но группировки
инструментов по ролям и стадиям нет.

**P9. Доменные события не покрывают агентскую часть.** Темы Kafka
(`apps/server/src/events.rs:144`) описывают репозиторий, MR, review, check
run, задачу и вызов MCP. Событий change, work package, lifecycle transition,
evidence и model call нет. Поэтому audit отвечает на «что произошло в
репозитории», но не на «что произошло в change».

**P10. Рост через change'ы без целевой модели.** 36 архивных и 36 активных
change'ов развили агентскую часть снизу вверх. Каждый был локально верным, но
понятия пересекаются: `agent_task` и `spec_change_task`, `managed_job_intent`
и `product_process_phase_invocation` описывают близкие вещи на разных уровнях.
Являются ли они дублями или разными уровнями одной модели, нужно проверить
при проектировании Ф1 [гипотеза]. Без целевой domain model такие пересечения
будут расти.

**Чего нет, хотя постановка это предполагает.** «Worktree manager» в коде
платформы отсутствует: `git worktree` не вызывается ни в `crates/git`, ни в
приложениях [код, поиск по `worktree add`]. Агентская работа идёт через
серверные ветки (`propose_file_change`), workspace платформы и checkout
внутри Job. Worktree используют внешние harness'ы (Claude Code, Codex) на
стороне клиента. Это подтверждает принцип BYOH: worktree — забота harness'а,
а не платформы.

---

## 4. Architecture Principles

Каждый принцип записан с ценой, чтобы его можно было оспорить.

1. **Control plane централизован, исполнение распределено.** Платформа решает
   *что*, *кому*, *с какими правами* и *что считается готовым*; *где*
   выполняется — решает scheduler. Цена: протокол между control plane и
   исполнителем должен работать при недоступности и задержках.
2. **Change — область действия, репозиторий — ресурс.** Каждая агентская
   сущность ключуется `engineering_change_id` + `work_package_id`;
   `repo_id` — атрибут ресурса внутри пакета. Цена: миграция run/task/context.
3. **Git — source of truth для того, что ревьюится как текст.** Код, спеки,
   определения xDLC, AgentDefinition, политики, архитектурная модель.
   Postgres хранит проекции и рабочее состояние. Цена: изменение определения
   требует MR (это и есть контроль изменений).
4. **Платформенные SPI владеют смыслом, адаптеры — переводом.** Типы Rig,
   rmcp, async-openai, Qdrant не появляются в доменных crate'ах. SPI вводится
   только вместе с первой реализацией и contract-тестом. Объявленный SPI без
   реализации считается долгом (P2).
5. **Доказательство важнее заявления.** Ни один переход lifecycle не
   выполняется по сообщению агента «готово»; только по Evidence с
   происхождением.
6. **Безопасность на границе инфраструктуры, а не в коде клиента.** Ключи
   моделей, egress, секреты и права — у gateway/broker, а не у worker'а.
7. **Bring Your Own Harness.** Платформа не IDE и не agent loop. Внешние
   harness'ы — равноправные клиенты; собственный loop платформы — одна из
   реализаций `AgentRuntime`.
8. **Postgres по умолчанию; новая система хранения — по измерению.** Вторая
   БД вводится, когда Postgres упёрся в измеренный предел. Цена: временами
   менее удобные запросы (графы — рекурсивные CTE).
9. **Modular monolith для control plane; отдельные deployables — по профилю
   нагрузки или зоне доверия.** Не по функции.
10. **Определения декларативны и проверяемы.** xDLC, AgentDefinition, политика
    — данные из конечного реестра примитивов, не исполняемый пользовательский
    код (продолжение D4 workbench'а).
11. **Сильная модель должна улучшать платформу, а не обесценивать её.**
    Платформа хранит то, что модель не может вывести сама: история решений,
    доказательства, права, процесс организации.

---

## 5. Target Architecture

### 5.1 Planes

Предложенное в постановке деление на семь planes принимается с двумя
поправками:

- **Interaction Plane не является отдельной архитектурной областью.** Это
  адаптеры доступа (web, REST, MCP, CLI, webhooks) поверх control plane.
  Выделять его в plane — значит создавать второй вход в домен.
- **Governance — не plane, а сквозной слой.** Policy, audit и evidence
  используются каждым plane. Отдельной остаётся только Evidence-служба.

Итоговая модель: **Access Layer → Control Plane → четыре платформы (Agent,
Model, Knowledge, Execution) + сквозной Governance.**

```mermaid
flowchart TB
  subgraph ACCESS["Access Layer (адаптеры, без домена)"]
    WEB["Web UI"]
    REST["REST API"]
    MCP["MCP server (agentgw)"]
    CLI["CLI / BYO harness"]
    HOOK["Webhooks in/out"]
  end
  subgraph CP["Control Plane (modular monolith: apps/server)"]
    EC["Engineering Change\n+ WorkGraph"]
    XDLC["xDLC Engine"]
    SPEC["Spec & Architecture\n(существующие)"]
    REV["Review & Merge Gate\n(существующие)"]
    GIT["Git hosting\n(лист, существующий)"]
  end
  subgraph AP["Agent Platform"]
    REG["Agent Registry"]
    ORCH["Agent Orchestrator\n(agent-controller)"]
    RT["AgentRuntime SPI\n(platform loop | external)"]
  end
  subgraph MP["Model Platform"]
    MGW["Model Gateway\n(единственный egress)"]
    MREG["Model Registry\n(catalog)"]
  end
  subgraph KP["Knowledge Platform"]
    CC["Context Compiler"]
    KI["Knowledge Ingestion"]
    KR["Knowledge Registry"]
  end
  subgraph EP["Execution Platform"]
    SCH["Execution Scheduler"]
    TGT["Targets: k8s Job, Kata,\nGPU pool, workstation"]
  end
  subgraph GOV["Governance (сквозной)"]
    POL["Policy Engine"]
    IDB["Identity Broker"]
    EVD["Evidence Service"]
    AUD["Audit"]
  end
  ACCESS --> CP
  CP --> AP
  AP --> MP
  AP --> KP
  AP --> EP
  CP --> GOV
  AP --> GOV
  MP --> GOV
  EP --> GOV
```

### 5.2 C4 Level 1 — System Context

```mermaid
C4Context
  title System Context — Enterprise Agentic Engineering Platform
  Person(eng, "Engineer / context engineer", "Ставит намерение, согласует спеку, ревьюит, принимает")
  Person(owner, "Approver / security officer", "Approval переходов xDLC, policy")
  Person(admin, "Platform admin", "Models, agents, runners, policies")
  System_Ext(harness, "BYO harness", "Claude Code, Codex, Cursor, IDE — клиенты платформы")
  System(platform, "Agentic Engineering Platform", "Control plane изменений, агентов, контекста, доказательств; Git hosting как ресурс")
  System_Ext(idp, "Keycloak / enterprise IdP", "Аутентификация людей, token exchange")
  System_Ext(models, "Model endpoints", "Локальные (vLLM, mistral.rs, llama.cpp) и одобренные облачные")
  System_Ext(cicd, "CI/CD and deploy", "Jenkins, ArgoCD")
  System_Ext(stands, "Стенды и runtime", "Dev, ИФТ, НТ; логи и метрики")
  System_Ext(dmz, "Knowledge acquisition zone", "DMZ: зеркалирование внешней документации")
  Rel(eng, platform, "Web / CLI / harness")
  Rel(harness, platform, "MCP + REST под agent identity")
  Rel(platform, idp, "OIDC, token exchange")
  Rel(platform, models, "только через Model Gateway")
  Rel(platform, cicd, "webhooks, check runs, deployment adapter")
  Rel(platform, stands, "deploy, observability adapter")
  Rel(dmz, platform, "подписанные Knowledge Artifacts")
  Rel(owner, platform, "approvals")
  Rel(admin, platform, "администрирование")
```

### 5.3 C4 Level 2 — Container View

```mermaid
C4Container
  title Container View — Architecture v2
  Person(eng, "Engineer")
  System_Ext(harness, "BYO harness")
  System_Ext(models, "Model endpoints")
  System_Boundary(core, "Trusted core zone") {
    Container(server, "control-plane", "Rust, axum (apps/server)", "Engineering Change, WorkGraph, xDLC, spec, review, git hosting, policy, evidence, REST")
    Container(mcp, "agentgw", "Rust, rmcp (в процессе control-plane)", "MCP tools, сгруппированные по ролям")
    Container(ctrl, "agent-orchestrator", "Rust (apps/agent-controller)", "Dispatch work packages, scheduler, reconciliation")
    Container(gw, "model-gateway", "Rust, axum", "OpenAI-compatible вход, routing, quota, ledger, классификация")
    Container(kw, "knowledge-workers", "Rust (+ опц. Python worker)", "Ingestion, embeddings, graph extraction, индексы")
    ContainerDb(pg, "PostgreSQL", "pgvector", "Состояние, проекции, ledger, evidence index, knowledge graph")
    ContainerDb(obj, "Object storage", "MinIO/S3", "Evidence bodies, journals, knowledge artifacts, context packages")
    ContainerDb(repo, "RepositoryStorage", "POSIX FS", "Git objects")
    ContainerQueue(bus, "Redpanda", "Kafka protocol", "Domain events через outbox")
  }
  System_Boundary(exec, "Execution zone") {
    Container(job, "agent-runtime Job", "Rust worker в k8s Job / Kata", "Platform agent loop")
    Container(val, "validation Job", "k8s Job", "Build/test на точном SHA")
  }
  Rel(eng, server, "HTTPS")
  Rel(harness, mcp, "MCP под agent identity")
  Rel(server, pg, "SQL")
  Rel(server, bus, "outbox → events")
  Rel(ctrl, server, "public task/run API")
  Rel(ctrl, job, "создаёт Job")
  Rel(job, mcp, "MCP tools")
  Rel(job, gw, "model calls (без ключа провайдера)")
  Rel(harness, gw, "model calls (опционально)")
  Rel(gw, models, "единственный egress к моделям")
  Rel(gw, pg, "ledger, admission")
  Rel(kw, bus, "consume events")
  Rel(kw, pg, "chunks, vectors, graph")
  Rel(kw, obj, "artifacts")
  Rel(server, repo, "git")
```

---

## 6. Bounded Contexts

Рекомендация: **9 bounded context'ов; отдельные процессы — по критериям
ADR-V2-006** (`agent-orchestrator` и `model-gateway` сразу, `knowledge-acquisition`
в Ф7, `knowledge-workers` условно). Границы контекстов — это crate'ы и владение
таблицами (ADR-V2-005); deployables — отдельное решение.

| Bounded context | Ответственность | Владеет | Deployable | Существующий код |
|---|---|---|---|---|
| **Source** | Git hosting, review, merge gate, check runs | repository, ref, merge_request, mr_*, check_run | control-plane | `crates/git`, review в `apps/server` |
| **Engineering Change** | EngineeringChange, WorkGraph, WorkPackage, RepositoryChange, change set | spec_change → engineering_change, repository_change, agent_task, workspace | control-plane | `crates/spec`, `spec_change_*`, `agent_workspace*` |
| **Specification & Architecture** | Specs, REQ-ID, архитектурная модель, conformance | spec_*, arch_* | control-plane | `crates/spec`, `crates/architecture` |
| **Lifecycle (xDLC)** | LifecycleDefinition, LifecycleInstance, transitions, gates | product_process_* → lifecycle_* | control-plane | `crates/spec/src/product_process.rs`, product process в server |
| **Governance** | Policy, identity broker, approvals, audit, evidence | policy, grants, audit_event, evidence_* | control-plane (evidence store — объектное хранилище) | `crates/auth`, risk/path policy, audit |
| **Agent** | AgentDefinition, AgentSession, Execution, dispatch, checkpoint | catalog profile, agent_run, checkpoint, journal | agent-orchestrator + control-plane API | `apps/agent-controller`, `crates/agent-controller` |
| **Model** | Model registry, routing, quota, ledger, usage | catalog provider/deployment, deployment_token_usage_* | **model-gateway** | model catalog в server |
| **Knowledge** | Ingestion, indexes, knowledge graph, context compiler, knowledge registry | code_chunk_*, *_embedding, decision_record, knowledge_artifact | **knowledge-workers** + compiler в control-plane | `crates/intelligence`, `crates/search`, indexers в server |
| **Execution** | Targets, scheduling, isolation classes, validation | managed_job_*, validation_execution, environment_* | agent-orchestrator | controller, validation |

**Почему не microservices по списку из постановки.** Из 18 предложенных
сервисов отдельными процессами могут быть только четыре, у каждого своя причина (критерии и условие выноса — `adr/ADR-V2-006-deployables.md`):

- `model-gateway` — отдельная зона доверия (единственный держатель ключей и
  egress) и другой профиль нагрузки (долгие стримы);
- `knowledge-workers` — CPU/GPU-инференс эмбеддингов; **условно**: довод «нельзя
  делить ядра с API» (P6) — гипотеза, вынос в Ф5 только после замера p95 API при
  переиндексации (ADR-V2-006);
- `agent-orchestrator` — уже отдельный по M1-B;
- `knowledge-acquisition` — в отдельной сетевой зоне (DMZ), раздел 14.

Остальное (`engineering-change-service`, `work-graph-service`, `xdlc-engine`,
`policy-engine`, `agent-registry`, `evidence-service`, `identity-broker`,
`audit-service`, `model-registry`, `context-compiler`, `knowledge-graph`,
`evaluation-service`) — **модули control plane**. Сеть между ними добавила бы
распределённые транзакции туда, где сейчас одна транзакция Postgres + outbox.

```mermaid
flowchart LR
  subgraph cp["control-plane (один процесс)"]
    src["source"]
    chg["engineering-change"]
    spc["spec-architecture"]
    lcy["lifecycle"]
    gov["governance"]
    agt["agent (API)"]
    kc["knowledge: context-compiler"]
  end
  orch["agent-orchestrator"]
  mgw["model-gateway"]
  kw["knowledge-workers"]
  acq["knowledge-acquisition (DMZ)"]
  chg --> src
  chg --> spc
  lcy --> chg
  lcy --> gov
  agt --> chg
  agt --> gov
  kc --> chg
  orch -->|"REST/MCP"| agt
  orch -->|"model calls via runtime"| mgw
  kw -->|"events"| kc
  acq -->|"signed artifacts"| kw
```

**Правило зависимостей crate'ов (расширение `ARCHITECTURE.md` §4.1).**
`metadata` разделяется по контекстам (`metadata-source`, `metadata-change`,
`metadata-lifecycle`, …). Контекст читает чужие данные только через порт
владельца, не через его таблицы. `xtask`-линт проверяет запрещённые рёбра,
как сейчас проверяется `git → auth`.

---

## 7. Domain Model

### 7.1 Агрегаты

Главный риск постановки — сделать `EngineeringChange` «агрегатом-богом», в
котором живут цели, граф, процесс, доказательства и deployment. Такой
агрегат станет узким местом блокировок и конфликтов версий. Поэтому
`EngineeringChange` — корень **идентичности и области действия**, но не
корень всех данных. Агрегаты разделены по инвариантам:

| Агрегат | Корень | Инвариант, который он защищает | Хранение |
|---|---|---|---|
| EngineeringChange | `EngineeringChange` | Goal, область (системы, репозитории), статус, ссылки на версии Specification | Git (спека) + Postgres (состояние) |
| WorkGraph | `WorkGraph` (версия) | DAG без циклов, контракты пакетов, ресурсы пакетов в области change'а | Postgres, версия неизменяема |
| WorkPackage | `WorkPackage` | Состояние пакета, claim/lease, acceptance criteria | Postgres |
| RepositoryChange | `RepositoryChange` | Ветка/MR в одном репозитории, статус слияния | Postgres (существующий) |
| LifecycleInstance | `LifecycleInstance` | Текущая стадия, посещения, только разрешённые переходы | Postgres, посещения append-only |
| AgentSession | `AgentSession` | Одна сессия агента под одной identity и одним grant | Postgres (`agent_run`) |
| Execution | `Execution` | Одна попытка на одной цели исполнения, ресурсы, isolation class | Postgres |
| ContextPackage | `ContextPackage` | Неизменяемый, content-addressed, воспроизводимый | Object storage + индекс в Postgres |
| Evidence | `Evidence` | Неизменяемое утверждение с субъектом, предикатом, происхождением, digest | Object storage + индекс в Postgres |
| AgentDefinition | `AgentDefinition` (версия) | Неизменяемая версия, lifecycle-статус, eval-результат | Git (YAML) + Postgres (проекция) |
| LifecycleDefinition | `LifecycleDefinition` (версия) | Конечный реестр стадий/переходов/gates | Git (YAML) + проекция |
| Policy | `PolicySet` (версия) | Детерминированное решение по фактам | Git + проекция |
| ModelDefinition | `ModelDeployment` (версия) | Endpoint, классификация, лимиты, capabilities | Postgres catalog (существующий) |
| KnowledgeArtifact | `KnowledgeArtifact` (версия) | Digest, provenance, лицензия, классификация, срок | Object storage + индекс |
| Evaluation | `EvaluationRun` | Набор, версия агента, метрики | Postgres + object storage |
| Deployment | `DeploymentOperation` | Идемпотентный ключ, наблюдаемое состояние | Postgres (существующий `external_operation`) |

### 7.2 Связи

```mermaid
erDiagram
  ENGINEERING_CHANGE ||--o{ SPECIFICATION_VERSION : "pins"
  ENGINEERING_CHANGE ||--|{ WORK_GRAPH : "has versions"
  WORK_GRAPH ||--|{ WORK_PACKAGE : "contains"
  WORK_PACKAGE ||--o{ WORK_PACKAGE : "depends on"
  WORK_PACKAGE ||--o{ RESOURCE_BINDING : "touches"
  RESOURCE_BINDING }o--|| REPOSITORY : "repo resource"
  RESOURCE_BINDING }o--o| DEPLOYMENT_UNIT : "deploy resource"
  WORK_PACKAGE ||--o| REPOSITORY_CHANGE : "produces"
  ENGINEERING_CHANGE ||--|| LIFECYCLE_INSTANCE : "governed by"
  LIFECYCLE_INSTANCE }o--|| LIFECYCLE_DEFINITION_VERSION : "pins"
  LIFECYCLE_INSTANCE ||--o{ STAGE_VISIT : "history"
  STAGE_VISIT ||--o{ TRANSITION_DECISION : "decided by"
  TRANSITION_DECISION }o--o{ EVIDENCE : "requires"
  WORK_PACKAGE ||--o{ AGENT_SESSION : "assigned"
  AGENT_SESSION }o--|| AGENT_DEFINITION_VERSION : "pins"
  AGENT_SESSION ||--|| AGENT_IDENTITY : "acts as"
  AGENT_SESSION ||--o{ EXECUTION : "attempts"
  EXECUTION }o--|| EXECUTION_TARGET : "runs on"
  AGENT_SESSION ||--|| CONTEXT_PACKAGE : "starts from"
  CONTEXT_PACKAGE }o--o{ KNOWLEDGE_ARTIFACT : "includes"
  AGENT_SESSION ||--o{ MODEL_CALL : "makes"
  MODEL_CALL }o--|| MODEL_DEPLOYMENT_VERSION : "routed to"
  EXECUTION ||--o{ EVIDENCE : "produces"
  REPOSITORY_CHANGE ||--o{ EVIDENCE : "subject of"
  AGENT_DEFINITION_VERSION ||--o{ EVALUATION_RUN : "evaluated by"
```

### 7.3 Ключевые value objects

- `ResourceRef` — `{kind: repo|deployment_unit|schema|environment|doc, id, ref?}`.
  Позволяет WorkPackage трогать не только репозитории.
- `PackageContract` — входные артефакты (ссылки + digest), выходные
  артефакты (типы), acceptance criteria (предикаты над Evidence), permissions
  (capabilities), бюджет (токены, время, стоимость).
- `CapabilitySet` — список разрешений вида `repo.write@{repo}`, `deploy.dev`,
  `ci.run`; пересечение AgentDefinition × WorkPackage × Policy.
- `EvidencePredicate` — тип утверждения из конечного реестра (`build.passed`,
  `tests.passed{suite}`, `security.scan{tool, max_severity}`,
  `deployed{env, version}`, `runtime.verified{env}`, `approved{role}`).
- `ContentDigest` — `sha256:` + размер; основа воспроизводимости.

### 7.4 Соответствие существующим таблицам (миграция, не замена)

| v2 | Существующее | Действие |
|---|---|---|
| EngineeringChange | `spec_change` | расширить: Goal, область, статус; `spec_change` остаётся спецификационным представлением |
| RepositoryChange | `repository_change` | без изменений |
| WorkPackage | `agent_task` (+ `spec_change_task` как определение) | `repo_id` → `ResourceRef`; добавить `work_package_id`, `resource_bindings`, `contract`; убрать дублирования состояния (раздел 7.5). **Поправка 2026-10-20 (`engineering-change`, D1 и D2):** нового `work_package_id` нет, пакет определяется парой «change + номер строки» и `agent_task.id`; `resource_bindings` и `contract` в Ф1b не вводятся, потребители — Ф2 и Ф6 |
| WorkGraph | `agent_task_dependency`, `spec_execution_plan` | ввести версию графа; рёбра остаются |
| LifecycleInstance | `product_process_execution` | `repo_id` → область EngineeringChange; посещения без изменений |
| AgentSession | `agent_run` | `repo_id` → nullable, обязательный `work_package_id` для новых run'ов. **Поправка 2026-10-20 (D1, D2):** `repo_id` остаётся обязательным до первого исполняемого пакета не-репозитория (Ф6); `work_package_id` нет, run ссылается на пакет через существующий `agent_task_id` |
| ContextPackage | `context_pack` | multi-resource manifest, бюджет, provenance |
| Evidence | check runs, validation, dev verification, provenance | единый индекс `evidence` + ссылки на исходные строки |
| AgentDefinition | catalog `Profile` | добавить lifecycle-статус и eval gate |

---

### 7.5 Инвентаризация пересечений (spike 2.4, 2026-10-15)

Вопрос: являются ли `spec_change_task`, `agent_task`, `managed_job_intent` и
`product_process_phase_invocation` дублями или уровнями одной модели. Сравнение
сделано по инвариантам (ключи, уникальности, состояния) и путям записи, а не
по названиям. База `master` `4015298e5`. Все факты — **[код]**; поведение
не проверялось прогоном. Подробности со ссылками —
`evidence/2.4-task-entities.md`.

**Вывод: это четыре уровня одной модели, не дубли.** Каждая сущность защищает
свой инвариант, и у каждой свой единственный путь записи. Но есть три реальных
дублирования состояния и одна находка, важная для Ф1.

| Сущность | Что это | Инвариант | Кто пишет | Уровень v2 |
|---|---|---|---|---|
| `spec_change_task` | проекция строки `tasks.md` из Git | `(spec_change_id, number)`, `done` = чекбокс в Git | только импорт спеки (`crates/spec/src/store.rs`, reconcile на push) | **определение** WorkPackage в версии WorkGraph |
| `agent_task` | claimable единица работы в одном репозитории | одна задача на пару `(spec_change_task_id, repository_change_id)`; атомарный claim; DAG через `agent_task_dependency`; виды `manual` / `review_follow_up` / `rework` | adopt, `create_task`, review follow-up, rework, фазы процесса | **WorkPackage** (исполняемый экземпляр) |
| `managed_job_intent` | резерв одной попытки managed Job для задачи | `UNIQUE(repo_id, dedup_key)`, `UNIQUE(operation_key)`; `attempt`; lease; `waiting_budget`; pin профиля | только `apps/server/src/managed_job_intents.rs` (reserve от controller'а) | **Execution** на цели «managed k8s Job» |
| `product_process_phase_invocation` | шаг процесса: стадия × посещение × фаза × попытка | `UNIQUE(execution_id, stage_id, visit_number, phase, phase_order, attempt_number)`; 1:1 с `agent_task` и с `agent_run` | только `crates/spec/src/store.rs` (старт и повтор стадии) | **шаг LifecycleInstance**, делегирующий работу WorkPackage |

**Три дублирования состояния:**

1. **Статус шага процесса зеркалит статус задачи триггером.**
   `product_process_phase_on_task_write` (`db/changelogs/0204`) переписывает
   `phase_invocation.status` при каждой смене `agent_task.status`. Вторая
   копия одного факта держится триггером в БД, а не моделью. v2: статус шага
   **выводится** из WorkPackage и Evidence, а не хранится.
2. **Порядок фаз записан дважды.** Старт стадии создаёт и `phase_order` у
   invocation, и рёбра `agent_task_dependency` между задачами фаз
   (`crates/spec/src/store.rs`, около строки 1040). Источник порядка — один
   (WorkGraph), второй — производный.
3. **Завершение — две правды.** `spec_change_task.done` (чекбокс в Git) и
   `agent_task.status`. Синхронизация односторонняя и только в момент adopt:
   отмеченная в Git строка закрывает открытую задачу
   (`crates/metadata/src/agent_task.rs`, `adopt`), а `complete_task` чекбокс
   не ставит. Расхождение видно в verdict'ах spec-reading-view. v2: Git
   хранит определение, завершение — факт WorkPackage и Evidence; чекбокс —
   представление, а не второй источник.

**Дефект, подтверждённый прогоном: каждая задача change'а попадает в каждый
репозиторий его scope.** `adopt(spec_change_id, repository_change_id, …)`
вставляет `agent_task` для **каждой** строки `spec_change_task` change'а, без
фильтра по репозиторию (`crates/metadata/src/agent_task.rs`, `adopt`).
Автоматическое принятие одобренного proposal вызывает `adopt` в цикле по
**всем** `repository_change` change'а (`apps/server/src/proposal_adoption.rs:183-199`).
Ограничить это нечем: `scope.yaml` содержит только список `repo_id` и
отвергает другие поля (`apps/server/src/spec_import.rs:143-152`). Прогон на
реальной БД (2026-10-15): 3 строки `tasks.md`, 2 репозитория в scope → 6
задач, каждый репозиторий получил все три
(`evidence/2.4-task-entities.md`). Следствие [частично подтверждено прогоном 2026-10-20: платформа принимает резерв
и создаёт run для чужой копии, работа worker'а не прогонялась,
`changes/archive/2026-10-20-task-resource-binding/evidence/dispatch-of-misplaced-task.md`]: для multi-repo change'а
managed dispatcher отправит агентов выполнять задачу бэкенда в репозитории
фронтенда и наоборот. Для
однорепозиторных change'ов (весь текущий MVP) дефект не проявляется. Это
прямое следствие P1: у строки `tasks.md` нет привязки к ресурсу. Ф1 решает
его привязкой WorkPackage к `ResourceRef`.

**Решение пользователя 2026-10-15: исправление — в Ф1**, отдельного change'а
сейчас нет. До Ф1 обходной путь — один change на один репозиторий. Change Ф1
обязан включить red-тест по сценарию прогона spike'а 2.4 (change на два
репозитория → каждая задача ровно в своём репозитории), увиденный красным на
текущем `adopt`.

**Следствия для Ф1 (уточнение раздела 7.4):**

- `agent_task` не заменяется, а становится WorkPackage: `repo_id` →
  `ResourceRef`, полиморфизм видов (`task_kind`) сохраняется.
- `spec_change_task` остаётся проекцией Git и становится определением пакета
  в версии WorkGraph, с привязкой к ресурсу.
- `managed_job_intent` остаётся как Execution одной цели; `ExecutionProvider`
  (раздел 13) обобщает его на другие цели.
- `product_process_phase_invocation` остаётся шагом процесса, но статус
  перестаёт храниться отдельно (дублирование 1), а порядок берётся из WorkGraph
  (дублирование 2).

## 8. Control Plane

**Состав:** Engineering Change, WorkGraph, Lifecycle, Spec & Architecture,
Source, Governance. Один процесс (`apps/server`), N реплик, Postgres + outbox.

**Engineering Change lifecycle (состояние сущности, не xDLC).**

```mermaid
stateDiagram-v2
  [*] --> Draft
  Draft --> Specified: спека согласована (approval evidence)
  Specified --> Planned: WorkGraph v1 сгенерирован и принят
  Planned --> InProgress: первый WorkPackage ready
  InProgress --> Validating: все пакеты дали RepositoryChange
  Validating --> InProgress: validation failed → rework пакета
  Validating --> Deploying: required evidence собраны
  Deploying --> RuntimeValidation: deployed evidence
  RuntimeValidation --> InProgress: runtime validation failed
  RuntimeValidation --> Accepted: human acceptance
  Accepted --> Released: merge + sync/archive спеки
  Draft --> Abandoned
  Specified --> Abandoned
  Planned --> Abandoned
  InProgress --> Abandoned
  Released --> [*]
  Abandoned --> [*]
```

Состояние change'а **выводится** из LifecycleInstance и Evidence, а не
пишется независимо. Это убирает класс расхождений «процесс в одной стадии,
change в другой».

**Генерация WorkGraph.** Propose-агент (существующий `ProposeLoop`,
`crates/agent-controller/src/propose.rs:13`) выдаёт `tasks.md` + `scope.yaml`.
`adopt_spec_change` материализует граф. v2 добавляет: (1) контракт пакета,
(2) ресурсные привязки вместо одного репозитория, (3) версию графа, чтобы
rework не стирал историю. Граф валидируется детерминированно: без циклов,
все ресурсы в области change'а, все acceptance criteria — предикаты из реестра.

```mermaid
flowchart LR
  WP1["WP1: DB schema\nresource: repo db-migrations\naccept: migration.applied@dev"]
  WP2["WP2: backend API\nresource: repo billing-svc\naccept: tests.passed, contract.verified"]
  WP3["WP3: Kafka schema\nresource: repo schemas\naccept: schema.compatible"]
  WP4["WP4: frontend\nresource: repo web\naccept: tests.passed"]
  WP5["WP5: Helm values\nresource: deployment_unit billing\naccept: deployed@dev"]
  WP6["WP6: integration tests\nresource: repo e2e\naccept: tests.passed@dev"]
  WP1 --> WP2
  WP3 --> WP2
  WP2 --> WP4
  WP2 --> WP5
  WP1 --> WP5
  WP5 --> WP6
  WP4 --> WP6
```

---

## 9. Agent Platform

### 9.1 AgentRuntime SPI

Существующий `AgentHarnessAdapter` (M5-B) — правильная идея и слишком узкий
контракт: `HarnessInvocation` несёт один репозиторий и строку prompt
(`crates/adapter-contracts/src/lib.rs:31`). v2 расширяет его, а не заводит
второй SPI.

```rust
// crates/agent-spi (new): no framework types cross this boundary.
#[async_trait]
pub trait AgentRuntime: Send + Sync {
    fn descriptor(&self) -> RuntimeDescriptor;                 // name, version, protocol, capabilities
    async fn readiness(&self) -> Result<RuntimeReadiness>;
    async fn start(&self, req: SessionStart) -> Result<SessionHandle>;
    async fn events(&self, h: &SessionHandle, after: u64) -> Result<Vec<SessionEvent>>;
    async fn checkpoint(&self, h: &SessionHandle) -> Result<CheckpointRef>;
    async fn resume(&self, from: CheckpointRef, req: SessionStart) -> Result<SessionHandle>;
    async fn cancel(&self, h: &SessionHandle) -> Result<SessionState>;
}

pub struct SessionStart {
    pub session_id: AgentSessionId,
    pub work_package: WorkPackageRef,          // replaces the single repository
    pub agent_definition: AgentDefinitionRef,  // pinned version
    pub context: ContextPackageRef,            // digest-addressed
    pub capabilities: CapabilitySet,           // already intersected by policy
    pub model_endpoint: GatewayEndpoint,       // gateway URL + session-scoped token, never a provider key
    pub tool_endpoint: McpEndpoint,            // agentgw URL + session-scoped token
    pub budget: Budget,
}
```

Реализации:

| Реализация | Назначение | Решение |
|---|---|---|
| `PlatformLoopRuntime` | существующий loop из `worker.rs` за SPI | **NEEDED NOW**: первая реализация, делает SPI живым |
| `ExternalHarnessRuntime` | BYO harness: платформа выдаёт identity, контекст, endpoint'ы; harness сам ведёт loop и отчитывается событиями | **NEEDED NOW**: формализует то, что уже делает Claude Code/Codex через MCP |
| `RigRuntime` | loop на Rig | **EXPERIMENT**: spike против `PlatformLoopRuntime` на одном наборе задач |
| `RemoteRuntime` | runtime в другой зоне/кластере по протоколу событий | DESIGN NOW / IMPLEMENT LATER |

### 9.2 Оценка Rust AI frameworks

| Кандидат | Оценка | Рекомендация |
|---|---|---|
| **Rig** (`rig-core`) | Зрелее остальных Rust-фреймворков: провайдеры, tools, RAG, vector stores [гипотеза: по состоянию экосистемы на 2026]. Но владеет loop'ом и форматом сообщений; usage, отмена и durable identity вызова — не его модель | Вторая реализация `AgentRuntime` (AV2-D8 = A); условия раздела 9.2a выполнены (spike 2.5, `rig-agent` 0.44.0), реализация и сравнение на eval-наборе — Ф3. Типы Rig не выходят за адаптер |
| **async-openai** | Типизированный клиент OpenAI. Своя модель ошибок, не видит unknown usage так явно, как свой транспорт | **Не брать.** Свой `openai_compatible.rs` уже лучше подходит; нужно сделать его единственным клиентом (P2) |
| **agent-harness / harness-rs** | Проверены spike'ом M5 (`managed-agent-execution/design.md:77-95`): process adapter и loop с compaction. Pre-1.0, alpha | Оставить как кандидатов адаптера для `ExternalHarnessRuntime` (process) |
| **genai, langchain-rust** | Обёртки над провайдерами | Не нужны: провайдеров закрывает gateway |

**Почему свой loop остаётся первым.** Он уже интегрирован с continuity,
checkpoint, journal, action budget и бюджетом токенов. Перевод этих свойств
на Rig — работа без новой ценности, пока spike не покажет выигрыш в качестве
или стоимости сопровождения.

### 9.2a Почему не переходить на Rig сразу (AV2-D8, принято 2026-10-15)

Пользователь спросил, что мешает перейти на Rig сразу, и после разбора
выбрал вариант A. Аргументы записаны здесь, чтобы решение не пересматривалось
без нового факта.

**Достоверность.** Исходники Rig при анализе не открывались: в
`~/.cargo/registry` их нет. Утверждения об API Rig ниже — **[гипотеза]** по
памяти. Утверждения о нашем коде — **[код]**. Spike из `tasks.md` (2.5)
заменяет гипотезы фактами.

**Что переносится.** Наш loop — это не «цикл вокруг вызова модели», а
≈9 тыс. строк `apps/agent-controller/src/worker*.rs`. Только в `worker.rs`
≈200 обращений к checkpoint, journal, admission, резерву бюджета, ожиданию
лимита и action budget [код]. Эти свойства прошли живые прогоны и закрыли
реальные дефекты: MLC 6.1 (хеш checkpoint, пауза для новых intent'ов),
задачи ACI, R6/R7 бюджета. Переход сразу означает переписать их поверх
чужого loop'а и заново доказать каждое, с red-тестом на каждое
(`IMPLEMENTATION_PRINCIPLES.md` §4).

**Пять точек конфликта:**

1. **Владение loop'ом.** Rig сам ведёт цикл «модель → tools → модель»
   (`multi_turn`) [гипотеза]. Платформе нужно встать перед **каждым**
   вызовом модели: атомарный резерв токенов (R1), durable identity запроса
   до outbound HTTP (R6), проверка pause/cancel execution (workbench D5/D7),
   action budget. Если hooks Rig не позволяют остановить цикл в этой точке с
   сохранением состояния, loop остаётся нашим, а Rig вырождается в клиента
   провайдера — то, что gateway и так даёт.
2. **Переносимое состояние.** Continuity (REQ-AWC) продолжает работу в
   **новом** Job из checkpoint. Если история хранится в типах сообщений Rig,
   сохранённые checkpoint'ы привязываются к сериализации Rig, и обновление
   crate ломает resume старых run'ов. Это ровно отвергнутый вариант A решения
   M5 (`openspec/changes/managed-agent-execution/design.md:53-62`):
   «поведение continuity начинает зависеть от native session конкретного
   harness».
3. **Usage.** У нас неизвестный usage — отдельное состояние, которое держит
   бюджет (R6, решение 2 `model-deployment-token-budget`). Если usage в Rig —
   числа с умолчанием 0 [гипотеза], неизвестный расход тихо станет нулём.
   Это прямое нарушение принятого контракта.
4. **Клиент провайдера.** После Ф0 все model calls идут в gateway по
   OpenAI-compatible протоколу. Главная ценность Rig — много провайдеров —
   не нужна. Его RAG и vector stores обходят Context Compiler и ACL внутри
   retrieval: их пришлось бы запретить.
5. **Зрелость.** Rig — pre-1.0, breaking changes между минорными версиями
   [гипотеза]. Каждое обновление трогает самый критичный путь: исполнение
   агента и сохранённое состояние.

**Что Rig дал бы реально:** типизированные tools, extractors, готовый
streaming, меньше своего кода разбора ответа. Это полезно, но переносится
точечно и не требует отдавать loop.

**Условие пересмотра.** Rig становится второй реализацией `AgentRuntime`,
если spike подтверждает все три пункта: (1) hooks до каждого model call с
возможностью остановить цикл и сохранить состояние; (2) неизвестный usage
выразим явно; (3) история диалога хранится в типах платформы, а не Rig.
Перевод основного loop'а на Rig — только по итогам сравнения двух реализаций
на одном eval-наборе (Ф3), не по README.

### Результат spike 2.5 (2026-10-15, `evidence/2.5-rig-runtime.md`)

Исходники Rig прочитаны, три условия проверены прогоном на `rig-core` /
`rig-agent` 0.44.0 (stub-сервер и реальный Ollama стенда). **Все три выполнены
с оговорками, поэтому Rig годится как вторая реализация `AgentRuntime` в Ф3.**
Основной loop остаётся платформенным до сравнения на eval-наборе.

| Условие | Результат | Оговорка |
|---|---|---|
| 1. hook до каждого model call с остановкой и сохранением состояния | **да.** `on_completion_call` срабатывает перед каждым вызовом, включая вызов после tool; `Stop` не пускает запрос (1 против 2 в контроле) и отдаёт историю с результатом tool; новый run из этой истории шлёт тот же запрос, что и контроль | пауза приходит как `Cancelled`, паузу и отмену различает флаг платформы; `max_turns` по умолчанию 1 |
| 2. неизвестный usage явен | **да, покомпонентно.** `Usage` — `Option<u64>` + `is_reported()`; пропавший usage — `None` | **агрегат `PromptResponse.usage` молча занижает** (turn без usage — тождество в `+=`): в ledger только usage из `ModelTurnFinished` / `CompletionCall` |
| 3. история в типах платформы | **да.** конвертер «OpenAI chat JSON ↔ Rig `Message`» без потерь на четырёх формах, запрос после возобновления из него совпадает с контролем | сериализованный `AgentRun` версионирован (`RUN_FORMAT = 2`) и отвергает чужой формат: в checkpoint платформы писать только сообщения, не `AgentRun` |

**Что изменилось в оценке 9.2a** (там, где текст был гипотезой):

- Пункт 1 («Rig владеет loop'ом»): цикл вынесен в crate `rig-agent`, а
  `rig-core` — только контракты. Нужная точка есть: hook до каждого вызова. Есть
  и sans-IO `AgentRun`, где драйвер платформы сам выполняет шаги.
- Пункт 2 (checkpoint в типах Rig): риск реален для сериализованного `AgentRun`,
  снимается платформенным форматом сообщений и конвертером.
- Пункт 3 («usage может молча стать нулём»): неверно покомпонентно, верно для
  агрегата.
- Пункт 5 («pre-1.0 churn»): подтверждено косвенно — раскладка crate'ов и
  нумерация (`rig-agent` 0.41–0.44) отличаются от ожидавшихся.
- Пункт 4 (мульти-провайдер и RAG избыточны за gateway): не проверялся.

**Форма интеграции `RigRuntime`:** резерв в `on_completion_call`, расчёт в
`on_model_turn_finished`; падение вызова — резерв без `settle` +
`run_settled(error)` → unknown (R6); `max_turns` явно; версия `rig-agent`
фиксируется в attempt. Rig шлёт лимит ответа как `max_tokens`; имя параметра
нормализует Model Gateway (решение 3, Ф0).

**Не проверено** (в Ф3 перед реализацией): отмена посреди стрима,
параллельные tool calls, reasoning-контент, hooks вокруг tool, ручное
драйвение `AgentRun` через `model_response`/`tool_results`, подмена имени
параметра лимита через `additional_params`, нагрузка.

### 9.3 Agent Registry и AgentOps

AgentDefinition = расширение catalog `Profile`, хранимое как YAML в Git
(источник), с проекцией в catalog (как `openspec/processes/*.yaml`, D2).

```yaml
kind: AgentDefinition
metadata: { name: rust-backend, version: 4.2.0 }
spec:
  runtime: { kind: platform-loop, protocol: 1 }
  capabilities_required: [rust, postgres]
  tools: { groups: [code-read, change-write, validation] }   # MCP tool groups, not 102 tools
  skills: [rust-ai-architect@3]
  models: { class: coder-large, data_classification_max: internal }
  context_strategy: code-first-v2
  permissions_max: [repo.read, repo.branch.create, ci.run, deploy.dev]
  isolation_class: sandboxed
  image: { registry: platform, digest: "sha256:..." }
  eval_suite: rust-backend-v5
lifecycle: candidate   # development → candidate → evaluation → approved → production → deprecated
```

Переход `evaluation → approved` требует Evidence `eval.passed{suite, version}`
с порогами из набора. Изменение модели, prompt, skills, tool groups или
context strategy создаёт новую версию и возвращает её в `candidate`.

### 9.4 Agent execution

```mermaid
sequenceDiagram
  participant LC as Lifecycle
  participant WG as WorkGraph
  participant OR as Orchestrator
  participant PO as Policy + Identity Broker
  participant CC as Context Compiler
  participant SC as Scheduler
  participant RT as AgentRuntime (Job)
  participant GW as Model Gateway
  participant MCP as agentgw
  participant EV as Evidence
  LC->>WG: stage Implementation active
  WG-->>OR: WorkPackageReady (event)
  OR->>PO: request identity(WP, AgentDefinition)
  PO-->>OR: AgentIdentity + CapabilitySet (TTL)
  OR->>CC: compile(WP, change, identity, stage, budget)
  CC-->>OR: ContextPackage digest
  OR->>SC: place(requirements, isolation, model class)
  SC-->>OR: target = k8s Job / Kata
  OR->>RT: start(SessionStart)
  loop agent loop
    RT->>GW: chat (session token)
    GW-->>RT: stream + usage
    RT->>MCP: tool call (session token)
    MCP-->>RT: result
  end
  RT->>MCP: propose_file_change / open_merge_request
  RT-->>OR: terminal outcome
  OR->>EV: request validation on exact SHA
  EV-->>WG: Evidence → acceptance criteria
```

---

## 10. Model Platform

### 10.1 Model Gateway

**Самое важное изменение v2 по соотношению цена/эффект.** Ни один агентский
процесс не получает ключ провайдера. Gateway:

- принимает OpenAI-compatible Chat Completions (тот же wire, что уже
  поддерживает worker) с **session token** вместо ключа;
- по токену определяет AgentSession → EngineeringChange → классификацию
  данных → разрешённые модели;
- выполняет **существующие** admission/reservation/ledger квоты
  (`model-deployment-token-budget`, R1–R12) уже не кооперативно;
- маршрутизирует по классу модели (`coder-large`, `reasoning`, `embedding`) и
  правилам: класс данных, локальность, стоимость, доступность (breaker D17);
- нормализует ответы провайдеров (usage unknown, `max_tokens` /
  `max_completion_tokens` по `output_cap_parameter` — решение 3 уже принято);
- пишет `ModelCall` с durable identity до outbound HTTP (R6) и OTel span.

```mermaid
flowchart LR
  RT["AgentRuntime\n(platform loop)"] -->|"session token"| GW
  EXT["BYO harness"] -->|"session token (опц.)"| GW
  IDX["knowledge-workers\n(embeddings, summaries)"] -->|"service token"| GW
  subgraph GW["model-gateway"]
    AUTHN["token → session → change"]
    CLS["data classification gate"]
    ROUTE["routing: class, locality, cost, breaker"]
    QUOTA["admission + reservation\n(существующий ledger)"]
    NORM["provider normalization"]
  end
  GW --> L1["local: vLLM / mistral.rs / llama.cpp\n(OpenAI-compatible)"]
  GW --> L2["local GPU pool"]
  GW --> C1["approved cloud provider"]
  GW --> LED[("Postgres ledger")]
```

**Ограничение, которое честно назвать.** BYO harness, который ходит в свою
модель напрямую (Claude Code с собственной подпиской), gateway не
контролирует. Это уже признано решением R2 (self-report без гарантии). В
закрытом контуре это решается сетевой политикой (egress только к gateway), а
не кодом платформы.

### 10.2 Model Registry

Существующий catalog (`Provider`, `Deployment`, версии, pin в run'е) —
**KEEP**. Добавить: `model_class`, `data_classification_max`, `locality`,
`capabilities` (tools, stream usage, context window), `cost`.
Настройки — на странице Models (правило пользователя), не в коде.

### 10.3 Локальный инференс

| Кандидат | Роль | Решение |
|---|---|---|
| vLLM / TGI (не Rust) | production-сервинг локальных LLM на GPU, OpenAI-compatible | **Fallback** для mistral.rs, если приёмочный прогон не пройден. Gateway говорит с ним как с любым OpenAI-compatible endpoint'ом |
| **mistral.rs** | Rust-сервинг LLM, OpenAI-compatible server, квантизация | **Выбран (AV2-D11 = B, 2026-10-15) с приёмочным условием** — см. ниже. Fallback — vLLM за тем же gateway |
| llama.cpp server | CPU/малые GPU, GGUF | EXPERIMENT для CPU-контуров без GPU |
| **Candle** | встроенный инференс в Rust-процессе | Только если появится задача встроенного малого инференса (reranker в процессе). Сейчас эмбеддинги закрыты `ort` + `fastembed` |
| `ort` + `fastembed` (в стеке) | эмбеддинги E5 | KEEP, но вынести из control-plane в knowledge-workers (P6) |
| tokenizers / tiktoken-rs | точный подсчёт токенов | Implementation detail за SPI `Tokenizer`; решение 2 `model-deployment-token-budget` (квота приблизительная) пока снимает необходимость |
| Burn, Linfa | обучение / классический ML | **DO NOT BUILD YET**: ML training не нужен |

**Принцип: Rust is the platform language, not the vendor-selection policy.**
Gateway и всё вокруг него — Rust. Сервинг моделей — лучший доступный
OpenAI-compatible сервер для данной аппаратуры.

**Приёмочное условие mistral.rs (AV2-D11).** Gateway отделяет сервинг от
домена, поэтому выбор обратим: замена сервера не трогает платформу. Довод
«Rust» сам по себе ничего не даёт: сервинг — отдельный процесс за HTTP.
Выбор подтверждается прогоном на целевом железе и целевой модели до того,
как контур на него опирается:

1. tool calls в стриме разбираются надёжно на целевой модели (для
   Qwen-coder — частое слабое место);
2. usage приходит в стриме (иначе запрос уходит в unknown по R6);
3. N параллельных агентских сессий держат приемлемые TTFT и throughput
   (continuous batching / PagedAttention [гипотеза о поддержке]).

Не пройден хотя бы один пункт — fallback на vLLM за тем же gateway, без
изменения платформы.

**Состояние на 2026-10-15:** прогон отложен (задача 2.6): GPU-узла нет.
До прогона выбор mistral.rs не подтверждён, и локальный контур на него не
опирается. Gateway (Ф0) от этого не зависит: он работает с любым
OpenAI-compatible endpoint'ом.

---

## 11. Context Fabric

**RAG — механизм, не архитектура.** Context Fabric = источники знаний +
индексы + граф + Context Compiler + политика отбора.

### 11.1 Context Compiler

Эволюция `context_pack`: он уже неизменяемый и content-addressed. v2 меняет
вход (WorkPackage вместо репозитория), добавляет бюджет, политику и
происхождение каждого элемента.

```mermaid
flowchart TB
  IN["Вход: WorkPackage + EngineeringChange\n+ AgentIdentity + Lifecycle stage\n+ PolicySet + Token budget"]
  IN --> SEL["1. Детерминированный отбор\n(граф: ресурсы пакета, зависимости,\nконтракты API/схем, владельцы)"]
  SEL --> RET["2. Retrieval\n(BM25 + vector + RRF,\nACL-фильтр внутри запроса)"]
  RET --> SEC["3. Security filter\n(классификация, cross-project,\ntrust уровня источника)"]
  SEC --> RANK["4. Rerank + бюджет\n(токены, дедупликация окон)"]
  RANK --> PACK["5. ContextPackage\nmanifest: элементы + digest\n+ source version + причина включения"]
  PACK --> STORE[("object storage\n+ индекс в Postgres")]
```

Свойства:

- **Детерминированный слой первым.** То, что следует из графа (файлы ресурсов
  пакета, контракт API, схема БД, ADR, привязанные к элементам архитектуры), не
  ищется векторно, а выбирается по связям. Векторный поиск дополняет.
- **Воспроизводимость.** Manifest хранит версию каждого источника (SHA,
  версию artifact'а, версию индекса, модель эмбеддингов). Повторная компиляция
  с тем же входом даёт тот же digest, когда retrieval детерминирован;
  иначе разница видна в manifest.
- **Traceable.** Каждый элемент несёт `reason` («resource of WP2»,
  «retrieved: score, query»), чтобы ревьюер видел, почему агент это видел.
- **Ссылки, а не тела.** Большие тела — по ссылке, агент дочитывает через MCP.

### 11.2 Разделение знаний и памяти

| Вид | Что | Где | Authoritative | Статус |
|---|---|---|---|---|
| Working Memory | разговор, tool results, план текущей сессии | journal run'а, checkpoint (существуют) | нет | KEEP |
| Episodic / Agent Memory | прошлые попытки, неудачные подходы, особенности репозитория | `lesson.rs` в `crates/agent-controller`, rework history | нет | DESIGN NOW / IMPLEMENT LATER |
| Enterprise Knowledge | код, спеки, ADR, стандарты, контракты | Git + Knowledge Registry | **да** | KEEP + расширить |
| Engineering Memory | прошлые changes, решения, сбои, тесты, инциденты, деплои | Evidence Graph + decision records | да (как факты) | NEEDED NOW через Evidence |

**Promotion flow — через существующий механизм MR.** Наблюдение агента
становится Enterprise Knowledge только через merge request в репозиторий
знаний (спека, ADR, стандарт, `AGENTS.md`). Review и Merge Gate уже существуют,
поэтому отдельный механизм approval не нужен. Это сильнее, чем отдельный
«knowledge approval workflow»: история, автор и решение сохраняются в Git.

```mermaid
flowchart LR
  OBS["Observation\n(agent lesson, rework reason)"] --> CAND["Candidate Knowledge\n(proposed MR в knowledge repo,\nметка ai-inferred)"]
  CAND --> GATE["Review + policy\n(существующий Merge Gate)"]
  GATE -->|"merged"| EK["Enterprise Knowledge\n(Git → ingestion)"]
  GATE -->|"rejected"| ARCH["остаётся episodic"]
```

---

## 12. Knowledge Architecture

### 12.1 Хранилища — по ролям, не по моде

| Роль | Рекомендация сейчас | Триггер пересмотра | Альтернатива |
|---|---|---|---|
| Lexical search | tantivy (в стеке) | — | — |
| Shared semantic retrieval | **pgvector** (в стеке) | измеренный предел: p95 retrieval > бюджета при фильтре по ACL, или объём > ~50–100 млн векторов на кластер [гипотеза], или нужен sparse+dense гибрид в одном индексе | **Qdrant** |
| Executor-local cache | нет | disconnected execution (workstation без сети) | **LanceDB** |
| Engineering Knowledge Graph | **Postgres**: таблицы узлов/рёбер + рекурсивные CTE | обход глубже 4–5 уровней с p95 > бюджета на реальном графе | HelixDB / Neo4j / Apache AGE |
| Agent memory | Postgres + object storage | — | Memvid: **не брать**, нет зрелости |

**Почему не Qdrant сейчас.** Требование «security filtering во время retrieval»
pgvector уже выполняет: ACL — это `WHERE` в том же SQL-запросе, что и ANN.
Известное ограничение HNSW + сильный фильтр (падение recall) решается
iterative scan (pgvector ≥ 0.8 [гипотеза: проверить версию расширения в
образе]) или partial index. Qdrant добавит второй источник правды, синхронизацию
ACL и эксплуатацию кластера. Это оправдано измерением, а не списком возможностей.
**Что сделать сейчас:** spike-бенчмарк фильтрованного recall на реальном
корпусе (16-репозиторная система — основная цель валидации,
`ARCHITECTURE.md:1278`).

**SPI вводятся вместе с первой реализацией:**

```rust
#[async_trait] pub trait KnowledgeStore: Send + Sync {
    async fn upsert(&self, items: &[KnowledgeChunk]) -> Result<()>;
    async fn search(&self, q: &RetrievalQuery, acl: &AclScope) -> Result<Vec<Hit>>; // ACL inside the query
    fn index_version(&self) -> IndexVersion;   // embedding model + chunker + schema
}
#[async_trait] pub trait KnowledgeGraphStore: Send + Sync {
    async fn upsert_nodes(&self, n: &[GraphNode]) -> Result<()>;
    async fn upsert_edges(&self, e: &[GraphEdge]) -> Result<()>;
    async fn neighbourhood(&self, from: &[NodeRef], q: &GraphQuery, acl: &AclScope) -> Result<Subgraph>;
}
```

Существующие `Embedder`/`VectorIndex` (`ARCHITECTURE.md:1196-1208`, по одной
реализации) переименовываются и расширяются, не дублируются.

### 12.2 Engineering Knowledge Graph

Граф — **логическая модель**, а не новая БД. Значительная часть узлов уже
есть: repository, arch_element (с external id), arch_relation,
deployment_unit, environment, organization (`kind=SYSTEM`), spec_requirement,
decision_record, merge_request, commit_index, code_symbol_occurrence.

| Узел | Источник истины | Ключ |
|---|---|---|
| System, Service (arch element) | `architecture.yaml` в Git | external id `ARCH-*` |
| Repository | платформа | `repo_id` |
| API, Event schema | файлы контрактов в Git (OpenAPI, AsyncAPI, Avro/Proto) | путь + версия |
| Database schema | миграции в Git | путь + changeset id |
| Deployment unit, Environment | inventory / `environment_*` | id |
| Team, Owner | IdP-группы + CODEOWNERS | group id |
| Requirement | спека в Git | `REQ-*` |
| Decision (ADR) | Git / `decision_record` | id |
| EngineeringChange | платформа | id |
| Incident | внешний ITSM через адаптер | external id |

Рёбра: `implements`, `exposes`, `consumes`, `owns`, `deployed_as`,
`decided_by`, `changed_by`, `caused`, `verified_by`. **Версионирование:**
каждое ребро несёт `valid_from_sha`/`valid_to_sha` (или время для внешних
источников). Это позволяет задать вопрос «какие потребители были у API на
момент change'а X». **События:** граф обновляется ingestion'ом по событиям
(`RepositoryUpdated`, `ArchitectureProjected`, `EngineeringChangeReleased`), а
не пересчитывается целиком.

### 12.3 Knowledge Ingestion

```mermaid
flowchart LR
  S["Source\n(Git push, spec import,\nKnowledge Artifact, ITSM)"] --> CD["Change detection\n(event + diff по SHA/digest)"]
  CD --> P["Parse\n(tree-sitter, OpenAPI,\nmarkdown, SQL)"]
  P --> N["Normalize"]
  N --> M["Extract metadata\n(path, owner, symbols, version)"]
  M --> C["Chunk\n(синтаксические окна)"]
  C --> E["Embed\n(через model-gateway или ORT)"]
  M --> G["Graph extraction\n(рёбра)"]
  E --> SC["Security classification\n(наследует ACL источника)"]
  G --> SC
  SC --> KS[("KnowledgeStore\n+ GraphStore")]
```

- **Инкрементально по построению:** вход — дельта (`old_sha..new_sha`,
  digest artifact'а), выход — upsert/delete только затронутых chunk'ов и рёбер.
  Существующие индексаторы уже частично так работают; v2 делает это
  контрактом `KnowledgeIngestor::index(delta)`.
- **Идемпотентность:** ключ chunk'а = `(source, path, chunk_range, index_version)`.
- **CocoIndex** — источник идей (декларативный incremental flow), не
  зависимость. Если понадобится Python-экосистема парсеров, она подключается
  как отдельный worker за очередью и `KnowledgeIngestor` SPI; ядро не меняется.

---

## 13. Execution Fabric

**Workload объявляет требования, scheduler выбирает цель.**

```rust
pub struct ExecutionRequirements {
    pub isolation_class: IsolationClass,   // existing M4-B classes
    pub resources: Resources,              // cpu, memory, gpu, ephemeral disk
    pub network: NetworkProfile,           // none | platform-only | gateway-only | allowlist
    pub data_classification: Classification,
    pub locality: Option<Locality>,        // region / cluster / workstation-of(user)
    pub image: ImageRef,                   // digest from AgentDefinition
    pub deadline: Duration,
}
#[async_trait] pub trait ExecutionProvider: Send + Sync {
    fn descriptor(&self) -> TargetDescriptor;           // capabilities, classes, capacity
    async fn submit(&self, w: ExecutionSpec) -> Result<ExecutionHandle>;
    async fn observe(&self, h: &ExecutionHandle) -> Result<ExecutionState>;
    async fn cancel(&self, h: &ExecutionHandle) -> Result<()>;
}
```

| Цель | Реализация | Статус |
|---|---|---|
| k8s Job (обычный / Kata) | существующий controller | KEEP, вынести за `ExecutionProvider` |
| validation Job | `durable-validation-runtime` | KEEP |
| GPU pool | k8s Job с `nodeSelector`/`resources.gpu` | DESIGN NOW |
| CI runner (Jenkins) | существующий Jenkins agent execution adapter (workbench D10, 4.7) | KEEP |
| Workstation разработчика | зарегистрированный runner под identity пользователя (BYOH), pull-модель | DESIGN NOW / IMPLEMENT LATER |
| Изолированный secure runner | отдельный кластер / namespace с выделенной сетью | DESIGN NOW |

**Scheduler** — функция в orchestrator: фильтр целей по требованиям
(жёсткие), затем score (стоимость, загрузка, локальность). Без отдельного
сервиса, пока целей меньше десятка. **Pull-модель для внешних целей:** цель
сама забирает работу (как сейчас claim задач), поэтому workstation за NAT не
требует входящих соединений.

---

## 14. xDLC Engine

### 14.1 Выбор механизма

| Вариант | Цена | Риск |
|---|---|---|
| A. Эволюция `product_process` (конечный реестр adapters, DAG + rework, evidence-условия) | малая: механизм есть, D1–D23 приняты | реестр примитивов придётся расширять осознанно |
| B. Внешний workflow engine (Temporal, Restate) | новая система, свой storage, свой модель-исполнения; durable execution «из коробки» | процесс уходит из Git-определения в код workflow; два источника правды о состоянии |
| C. Общий BPMN/DSL-движок | большая | произвольный исполняемый DSL противоречит D4 и модели безопасности |

**Рекомендация: A.** Определение остаётся данными в Git, исполнение —
существующим controller'ом. Durable execution уже обеспечен в нужных местах
(visits, invocations, checkpoints). Temporal пересмотреть, если число
типов long-running операций с компенсациями вырастет настолько, что их
ручная durable-реализация станет главной статьёй затрат.

### 14.2 Обобщение

- Снять D3: execution ↔ EngineeringChange, а не repo/change.
- Переход = `TransitionRule { from, to, kind: forward|rework, requires: [EvidencePredicate], human_decision?: Role }`.
- **Тестируемость определений:** `xtask lifecycle-test <definition> <scenario>`
  прогоняет определение на сценарии из фактов (Evidence) без исполнения.
  Сценарии лежат рядом с определением в Git.
- Определение организации наследуется: org default → system → repository
  override (как working agreement уже разрешается по уровням).

```mermaid
stateDiagram-v2
  [*] --> Specification
  Specification --> Architecture: approved{spec_owner}
  Architecture --> Implementation: approved{architect} | arch.conformance.ok
  Implementation --> Validation: all WP → RepositoryChange
  Validation --> Implementation: rework (tests.failed | review.changes_requested)
  Validation --> Security: tests.passed ∧ build.passed
  Security --> Implementation: rework (security.scan > threshold)
  Security --> Deployment: security.scan ≤ threshold
  Deployment --> RuntimeValidation: deployed{dev}
  RuntimeValidation --> Implementation: rework (runtime.verified = false)
  RuntimeValidation --> Approval: runtime.verified{dev}
  Approval --> [*]: approved{owner} → merge, sync, archive
```

---

## 15. Evidence Architecture

**Evidence = неизменяемое утверждение.** Структура совместима с in-toto
Attestation (subject + predicateType + predicate): это открытый стандарт
цепочки поставок, его читают инструменты SLSA [гипотеза: совместимость
проверить на одном реальном consumer'е].

```text
Evidence {
  id, digest(sha256 body),
  subject: [ResourceRef + digest]      // commit SHA, image digest, context digest
  predicate_type: EvidencePredicate    // build.passed, tests.passed, deployed, approved, eval.passed ...
  predicate: {...}                     // tool, version, counts, thresholds
  produced_by: { kind: execution|human|external_system, id, identity }
  engineering_change_id, work_package_id?
  produced_at (server time), signature?  // signing — DESIGN NOW / IMPLEMENT LATER
}
```

- Тело — в object storage по digest, индекс и рёбра — в Postgres.
- **Существующие источники становятся производителями Evidence**, их таблицы
  остаются: check run (`mr_status_check`) → `build.*`/`tests.*`;
  `validation_execution` → `tests.*` на точном SHA; `dev_verification_session`
  → `deployed`, `runtime.verified`; `agent_provenance` → `authored_by`;
  conversation approval → `approved`; MR review → `review.*`.
- **Сообщение агента — не Evidence.** Terminal outcome run'а создаёт только
  `agent.reported` (низкое доверие), который не удовлетворяет ни одному
  acceptance criterion (уже так: «terminal run без evidence не зелёный»,
  workbench 2.3).

```mermaid
flowchart LR
  REQ["Requirement REQ-*"] --> SPC["Specification version"]
  SPC --> EC["EngineeringChange"]
  EC --> WP["WorkPackage"]
  WP --> SES["AgentSession\n(agent def v, model v, context digest)"]
  SES --> RC["RepositoryChange → commit SHA"]
  RC --> B["Evidence: build.passed"]
  RC --> T["Evidence: tests.passed"]
  RC --> S["Evidence: security.scan"]
  RC --> D["Evidence: deployed{dev, version}"]
  D --> R["Evidence: runtime.verified"]
  R --> A["Evidence: approved{owner}"]
  A --> REL["Released"]
```

Запрос «почему разрешено» = обход этого графа от Released назад. Он
реализуется рекурсивным запросом по индексу, без отдельной графовой БД.

---

## 16. Security Architecture

### 16.1 Trust zones

```mermaid
flowchart TB
  subgraph Z0["Z0 Internet"]
    INET["внешняя документация, пакеты, CVE"]
  end
  subgraph Z1["Z1 Acquisition DMZ"]
    ACQ["knowledge-acquisition:\nmirror, scan, classify, sign"]
  end
  subgraph Z2["Z2 Trusted core"]
    CPZ["control-plane, agentgw, Postgres, object storage"]
    MGWZ["model-gateway (egress к моделям)"]
    KWZ["knowledge-workers"]
  end
  subgraph Z3["Z3 Execution (untrusted code)"]
    JOBS["agent Jobs, validation Jobs (Kata по классу)"]
  end
  subgraph Z4["Z4 Model serving"]
    LLM["local model servers / GPU"]
  end
  subgraph Z5["Z5 Workstations (BYOH)"]
    WS["harness под agent identity"]
  end
  INET --> ACQ
  ACQ -->|"однонаправленная синхронизация\nподписанных artifacts"| KWZ
  JOBS -->|"только MCP + gateway"| CPZ
  JOBS --> MGWZ
  MGWZ --> LLM
  WS -->|"MCP + gateway, mTLS"| CPZ
```

Правило сети: Z3 не имеет egress, кроме agentgw, model-gateway и (если
разрешено классом) git-зеркала пакетов. Это требует CNI с NetworkPolicy:
факт G4 (`openspec/project.md:197-201`) — **на текущем стенде политики не
применяются**. Пока это так, сетевая изоляция стенда не доказана.

### 16.2 Agent identity

```mermaid
sequenceDiagram
  participant H as Human (Keycloak JWT)
  participant IB as Identity Broker
  participant P as Policy
  participant A as Agent session
  participant T as Tool (agentgw / gateway / git)
  H->>IB: delegate(EngineeringChange, WorkPackage, AgentDefinition)
  IB->>P: capabilities = AgentDef.max ∩ WP.contract ∩ Policy(change, stage, classification)
  P-->>IB: CapabilitySet
  IB-->>A: agent token (TTL, parent=H, ec, wp, def@v, caps)
  A->>T: call with agent token
  T->>P: authorize(token, action, resource)
  P-->>T: allow / deny (+ reason)
```

- **Токен агента выпускает Identity Broker платформы** (механизм self-issue
  уже есть, `ARCHITECTURE.md:225`). Вход — проверенный токен человека из
  Keycloak, выход — короткоживущий JWT с `act`/`sub` человека,
  `engineering_change_id`, `work_package_id`, `CapabilitySet` и узкой
  audience. Spike 2.3 (2026-10-15, `evidence/2.3-keycloak-token-exchange.md`)
  проверил token exchange Keycloak 26.0 на стенде. Обмен работает и
  подчиняется permission, но audience не сужается, а расширяется (исходная
  `platform-api` сохраняется), `exp` наследуется от токена человека, а поля
  запроса (change, package, capabilities) молча игнорируются. Поэтому
  Keycloak остаётся источником личности человека, но не выпускает токен
  агента.
- **ABAC** на существующем casbin: атрибуты — change, stage, classification,
  resource, capability. Пример матрицы из постановки (`deploy.production DENY`)
  выражается напрямую.
- Grant **никогда не расширяется** во время сессии. Нужно больше прав —
  блокер и новая сессия (продолжение «Границы автономности» из
  `tasks/multiaagent_env/roadmap.md`).

### 16.3 Угрозы и защиты

| Угроза | Защита |
|---|---|
| Prompt injection через внешние знания | Knowledge Artifact проходит content-security анализ в DMZ; в ContextPackage внешнее содержимое помечено как data с уровнем trust; инструменты с побочными эффектами требуют capability, которую контекст не выдаёт; high-risk действия — через human approval (risk policy) |
| Poisoned documentation | provenance + digest + trust-уровень источника; версия документации привязана к версии библиотеки; artifact без подписи DMZ не индексируется |
| Malicious repository | агентский код исполняется только в Z3; validation Job без egress; секреты не монтируются в Job, кроме выданных grant'ом |
| Compromised MCP server | внешние MCP-серверы подключаются только через agentgw как прокси с allowlist инструментов и аудитом; прямого подключения агента к стороннему MCP в Z3 нет |
| Cross-project context leakage | ACL внутри retrieval-запроса; ContextPackage компилируется под identity сессии; adversarial-тест «низкопривилегированный principal не получает фрагмент, который не может `git show`» (`ARCHITECTURE.md:1457`) |
| Agent privilege escalation | неизменяемый CapabilitySet; propose-not-merge; запрет merge в MCP; path policy; action budget; kill-switch |
| Утечка ключей моделей | ключи только в model-gateway (Vault); Job получает session token с TTL |
| Подделка Evidence | Evidence производят только платформенные исполнители и аутентифицированные внешние системы; `agent.reported` не удовлетворяет критериям; подпись — фаза 6 |
| Supply chain образов | образ по digest из allowlist профиля (существующее M4-B); SBOM и подпись образов — DESIGN NOW |

---

## 17. Observability

Один causal trace на AgentSession (OpenTelemetry: trace = session,
spans = model call, tool call, execution, validation). Атрибуты span'ов:
`agent.definition.version`, `model.deployment.version`, `context.digest`,
`engineering_change.id`, `work_package.id`, `execution.target`, usage, cost,
retries. Существующие journal (`agent_run_journal_entry`), task history и
`mcp_audit` остаются **хранилищами содержимого**; trace даёт связи и время.
Экспорт — существующий OTLP в OpenObserve. A2A-вызовы — когда появятся.

---

## 18. Data & Storage Architecture

| Данные | Canonical source | Проекции / копии |
|---|---|---|
| Код | Git (`RepositoryStorage`) | commit_index, chunks, symbols |
| Спеки, ADR, xDLC definitions, AgentDefinition, policy, architecture.yaml | Git | Postgres-проекции с `source_sha`/`last_good_sha` |
| EngineeringChange state, WorkGraph, WorkPackage, sessions, executions | Postgres | events через outbox |
| Lifecycle visits, transition decisions | Postgres (append-only) | events |
| Evidence | object storage (тело по digest) | индекс + рёбра в Postgres |
| ContextPackage | object storage | индекс в Postgres |
| Agent journals | object storage (существующее) | индекс в Postgres |
| Model ledger | Postgres (существующее) | метрики |
| Knowledge chunks, vectors | **производные**: Postgres/pgvector | перестраиваются из источников |
| Knowledge graph | **производный**: Postgres | перестраивается из источников |
| Knowledge Artifacts (внешние) | object storage (immutable, versioned) | chunks/vectors |
| LFS, build artifacts | object storage (`BlobStore`) | — |
| Секреты | Vault / KMS-envelope (существующее) | — |
| Executor-local cache | локальный диск цели | производный, выбрасываемый |

**Event sourcing — только где история и есть данные:** lifecycle visits,
evidence, model ledger. Они уже append-only. Остальное — обычное
транзакционное состояние + outbox. Event sourcing для EngineeringChange
**не делать**: проекция из событий усложнит запросы и миграции без новой
гарантии.

---

## 19. Integration Architecture

| Граница | Протокол | Решение |
|---|---|---|
| Агент ↔ инструменты/данные | MCP (существующий agentgw, `rmcp`) | KEEP; группировать инструменты (P8) |
| Агент ↔ модель | OpenAI-compatible через gateway | NEEDED NOW |
| Агент ↔ агент | A2A | **DO NOT BUILD YET**: взаимодействие идёт через WorkGraph и артефакты, не через диалог агентов |
| Control plane ↔ orchestrator | существующие REST/MCP (M1-B) | KEEP |
| Control plane ↔ CI/CD | webhooks + check runs + DeploymentAdapter | KEEP |
| Control plane ↔ внешние Git-хостинги | нет: AV2-D3 = B, `GitProviderAdapter` удаляется | вне v2 |
| Control plane ↔ observability стендов | `ObservabilityAdapter`: в production реализации нет (только тестовый double), решение «реализовать или удалить» — в Ф2 (ADR-V2-004) | REFACTOR |
| Внутренние события | Kafka protocol + outbox | KEEP; добавить события раздела 29 |
| Внешние MCP-серверы (Context7 и др.) | через agentgw-прокси | DESIGN NOW |

### 19.1 Event model

Все события публикуются через существующий outbox в той же транзакции, что и
изменение состояния. Каждое событие несёт `actor` (human / agent session /
system) — это закрывает пробел «события не знают, кто это сделал»
(`ARCHITECTURE.md:675`).

| Событие | Производитель | Потребители | Режим |
|---|---|---|---|
| `EngineeringChangeCreated` / `...StatusChanged` | engineering-change | audit, UI, knowledge-workers | async |
| `WorkGraphGenerated` (версия) | engineering-change | orchestrator, audit | async |
| `WorkPackageReady` | engineering-change | orchestrator | async (claim/lease — синхронно в БД) |
| `AgentSessionStarted` / `...Completed` / `...Failed` | agent | lifecycle, audit, evals | async |
| `ExecutionStarted` / `ExecutionFinished` | orchestrator | agent, audit | async |
| `ModelCallCompleted` | model-gateway | ledger (синхронно), audit, cost | ledger sync, остальное async |
| `EvidenceProduced` | evidence | lifecycle, engineering-change, UI | async |
| `LifecycleTransitionRequested` | lifecycle / human | policy (синхронно) | sync решение, async уведомление |
| `LifecycleTransitionApproved` / `...Rejected` | lifecycle | engineering-change, orchestrator | async |
| `ValidationFailed` | validation → evidence | lifecycle (rework) | async |
| `DeploymentCompleted` / `RuntimeValidationFailed` | deployment adapter → evidence | lifecycle | async |
| `KnowledgeArtifactAccepted` | knowledge registry | knowledge-workers | async |
| `AgentDefinitionPromoted` | agent registry | orchestrator, audit | async |

**Где что:**

- **Synchronous API:** команды пользователя и агента (создать change,
  claim пакета, решение по переходу, model call через gateway, MCP tool call),
  авторизация, admission квоты.
- **Async messaging:** уведомление потребителей о фактах (таблица выше),
  ingestion, audit, eval-триггеры.
- **Event sourcing:** только lifecycle visits/decisions, evidence, model
  ledger — то, что уже append-only.
- **Transactional state:** всё остальное (change, graph, package, session,
  execution, catalog).

MCP и A2A — протоколы интеграции, а не домен. Домен ничего не знает о rmcp:
это уже почти так, кроме того, что agentgw держит заметную часть логики
политики (`gateway/run_policy.rs`). Эту логику нужно перенести в governance.

---

## 20. Deployment Architecture

```mermaid
flowchart TB
  subgraph K8S["Kubernetes (on-prem, air-gapped)"]
    subgraph NSCORE["ns: platform-core"]
      CPD["control-plane\nDeployment, N реплик, stateless*"]
      ORD["agent-orchestrator\nDeployment, 2 реплики, leader-less (lease)"]
      GWD["model-gateway\nDeployment, N реплик, stateless"]
      KWD["knowledge-workers\nDeployment, HPA по lag очереди"]
    end
    subgraph NSDATA["ns: platform-data (stateful)"]
      PGS[("Postgres HA\nPatroni + PgBouncer")]
      RPS[("Redpanda\nStatefulSet")]
      MNS[("MinIO\nStatefulSet")]
      VLT[("Vault")]
      FS[("RepositoryStorage\nPOSIX / replicated")]
    end
    subgraph NSEXEC["ns: agent-exec (Kata runtimeClass)"]
      JOBS["agent / validation Jobs\nephemeral"]
    end
    subgraph NSGPU["ns: model-serving (GPU nodes)"]
      VLLM["vLLM / mistral.rs\nDeployment per model"]
    end
  end
  subgraph DMZ["Отдельный кластер / сеть: DMZ"]
    ACQD["knowledge-acquisition"]
  end
  CPD --> PGS
  CPD --> RPS
  CPD --> MNS
  CPD --> FS
  ORD --> JOBS
  JOBS --> CPD
  JOBS --> GWD
  GWD --> VLLM
  KWD --> GWD
  ACQD -.->|"signed bundle, однонаправленно"| KWD
```

| Компонент | Stateful | Горизонтально | Latency-sensitive | GPU |
|---|---|---|---|---|
| control-plane | нет* | да | да (API, git) | нет |
| agentgw | нет (в процессе control-plane) | да | да | нет |
| agent-orchestrator | нет (lease в Postgres) | да, ограниченно | нет | нет |
| model-gateway | нет | да | да (TTFT) | нет |
| knowledge-workers | нет | да | нет | опционально |
| model serving | модели на диске | да, по модели | да | **да** |
| Postgres, Redpanda, MinIO, Vault, RepositoryStorage | да | по своим механизмам | да | нет |
| agent / validation Jobs | эфемерные | да | нет | опционально |

\* Оговорка: tantivy-индекс сейчас локален узлу (`apps/server/src/config.rs:506`),
поэтому реплики control-plane не полностью одинаковы. v2 переносит построение
индексов в knowledge-workers. Где именно будет жить lexical-индекс (общий том,
перестройка на каждом узле или отдельный поисковый сервис), решается в фазе
Context Fabric.

**Multi-cluster:** control plane в одном кластере (single write region, как в
`ARCHITECTURE.md` §4.7). Execution targets и model serving могут быть в других
кластерах: pull-модель и gateway это допускают без изменения домена.

---

## 21. Technology Choices

| Область | Выбор | Статус | Почему |
|---|---|---|---|
| Язык платформы | Rust | KEEP | весь control plane уже на нём |
| HTTP | axum | KEEP | в стеке |
| БД | Postgres + pgvector | KEEP | раздел 12 |
| События | Redpanda (Kafka protocol) + outbox | KEEP | в стеке |
| Объекты | MinIO / S3 через OpenDAL | KEEP | в стеке |
| Секреты | Vault | KEEP | в стеке |
| IdP | Keycloak (личность человека; токен агента — Identity Broker платформы) | KEEP | раздел 16, spike 2.3 |
| Authorization | casbin (ABAC) | KEEP + расширить атрибуты | в стеке |
| MCP | rmcp | KEEP | в стеке |
| Model transport | собственный `openai_compatible.rs` | REFACTOR → единственный клиент | P2 |
| Agent runtime | свой loop | KEEP за SPI; Rig — EXPERIMENT | раздел 9 |
| Локальный сервинг LLM | mistral.rs (fallback vLLM; llama.cpp для CPU) | ВЫБРАН с приёмочным условием | раздел 10.3, AV2-D11 |
| Эмбеддинги | ort + fastembed | KEEP, перенести в workers | P6 |
| Lexical search | tantivy | KEEP | в стеке |
| Vector DB | pgvector → Qdrant по триггеру | DO NOT BUILD YET | раздел 12 |
| Graph DB | Postgres → HelixDB/AGE по триггеру | DO NOT BUILD YET | раздел 12 |
| Workflow engine | product_process → Temporal по триггеру | DO NOT BUILD YET | раздел 14 |
| Evidence format | in-toto Attestation | DESIGN NOW | раздел 15 |
| Parsing | tree-sitter | EXPERIMENT (chunking, symbols) | раздел 12 |
| Isolation | Kata runtimeClass | KEEP | M4-B |
| Network policy | CNI с NetworkPolicy (Cilium/Calico) | NEEDED на стенде | G4 |

---

## 22. Existing Components: KEEP / REFACTOR / REPLACE / REMOVE

| Компонент | Решение | Обоснование |
|---|---|---|
| Git layer (`crates/git`: git binary transport + gitoxide) | **KEEP** | Лист по построению, решение §6 верно; v2 не трогает transport |
| RepositoryStorage / BlobStore | **KEEP** | физика хранения не меняется |
| Review, Merge Gate, check runs | **KEEP** | становятся производителями Evidence |
| Worktree manager | **не существует** | worktree — забота BYOH harness'а; платформе не нужен |
| MCP (`crates/agentgw`, 102 tools) | **KEEP BUT REFACTOR** | группы инструментов по ролям/стадиям; политику — в governance; прокси для внешних MCP |
| Orchestration (`apps/agent-controller`) | **KEEP BUT REFACTOR** | становится agent-orchestrator: dispatch WorkPackage, scheduler, `ExecutionProvider` |
| Agent execution (worker loop в `worker.rs`) | **KEEP BUT REFACTOR** | за `AgentRuntime` как `PlatformLoopRuntime`; model calls — через gateway |
| Worker'овский OpenAI-клиент (`worker.rs`, `model_verify.rs`) | **REPLACE** | одним `ModelAdapter` (`openai_compatible.rs`), а затем gateway |
| Прямая выдача ключа модели worker'у | **REPLACE** | session token к gateway |
| `AgentHarnessAdapter` (0 реализаций) | **REFACTOR** | в `AgentRuntime` с первой реализацией |
| `GitProviderAdapter` (0 реализаций) | **REMOVE** | AV2-D3 = B: внешние Git-хостинги вне v2; вернуться отдельным решением при первом заказчике с внешним хостингом |
| `InferenceProvider` в `ARCHITECTURE.md` (0 реализаций) | **REMOVE** | заменяется клиентом gateway |
| Storage (`crates/metadata` одним crate'ом) | **KEEP BUT REFACTOR** | разделить по bounded context; одна БД остаётся |
| Model catalog, quota ledger, breaker | **KEEP** | исполняется на gateway |
| Context pack | **KEEP BUT REFACTOR** | в ContextPackage с компилятором |
| Indexers + embeddings в `apps/server` | **KEEP BUT REFACTOR** | перенести в knowledge-workers |
| CI/build pipeline (внешний Jenkins/ArgoCD, `.platform/tasks.yaml`) | **KEEP** | v2 не строит свой CI |
| Отложенный in-house Pipeline Engine (`ARCHITECTURE.md` §3.3, Phase 6) | **REMOVE из целевой архитектуры** | его роль закрывают Execution Fabric (ExecutionProvider) и validation runtime; два движка исполнения не нужны |
| Validation pipeline (`validation_execution`, durable-validation-runtime) | **KEEP** | производитель Evidence |
| Events (Kafka + outbox + DLQ) | **KEEP BUT REFACTOR** | добавить события change/lifecycle/evidence/model call; actor identity в событиях (пробел `ARCHITECTURE.md:675`) |
| Task/job model (`agent_task`, `managed_job_intent`, `spec_change_task`, `product_process_phase_invocation`) | **KEEP BUT REFACTOR** | свести в WorkPackage + Execution; убрать дубли |
| Deployment (`DeploymentAdapter`, environments, Dev verification) | **KEEP** | ресурсы WorkPackage и производители Evidence |
| Product process (workbench) | **KEEP BUT REFACTOR** | становится xDLC engine; снять D3 |
| Agent profiles (catalog Profile) | **KEEP BUT REFACTOR** | AgentDefinition с lifecycle и eval gate |
| Architecture model / conformance | **KEEP** | основа Engineering Knowledge Graph |
| Plugin host (wasmtime) | **KEEP** | используется для диалектов inventory |
| Conversation (durable chat) | **KEEP** | Access Layer; привязать сессии к EngineeringChange |

---

## 23. Migration Strategy

Strangler внутри одного кода, без rewrite:

1. **Сначала nullable, потом обязательное.** `engineering_change_id` и
   `work_package_id` добавляются nullable рядом с `repo_id`; новые run'ы
   заполняют оба; старые читаются. `repo_id` перестаёт быть обязательным
   только после того, как все пути записи заполняют новые поля
   (additive-миграции, как требует `model-deployment-token-budget` R4).
   **Поправка 2026-10-20 (`engineering-change`, D1 и D2):** `work_package_id` не вводится (пакет есть
   `agent_task`); идентичность change'а — существующий `spec_change.id` (AV2-D2), и `agent_run` уже несёт
   `spec_change_id`; `repo_id` остаётся обязательным до Ф6. Остальное правило (additive, старые читаются) сохраняется.
2. **SPI с первой реализацией, затем переключение.** Каждый SPI вводится как
   обёртка над существующим кодом с contract-тестом, увиденным красным.
   Переключение вызова — отдельный срез.
3. **Обратная совместимость MCP.** Старые инструменты с `repo_id` остаются и
   внутри разрешают change/package по умолчанию. Новые группы добавляются
   рядом. Удаление — после измеренного нулевого использования (`mcp_audit`).
4. **Gateway в режиме shadow, затем enforce.** Сначала worker ходит через
   gateway, а ключ ещё есть; затем ключ отзывается. Переключение по
   deployment'у.
5. **Каждая фаза — свой change** с REQ-ID, tasks.md, evidence, по правилам
   `agent-working-agreement`.

**Отношение к текущему MVP.** Открытые задачи `ai-product-lifecycle-workbench`
(3.1–5.1) и `durable-validation-runtime` — критический путь MVP. v2 не должен
их остановить. Фаза 0 и Model Gateway не пересекаются с ними по коду
настолько, чтобы мешать. Снятие D3 (фаза 2) — после приёмки 5.1. Порядок
принят решением AV2-D7 = A.

---

## 24. Roadmap

Порядок отличается от постановки: Model Gateway поднят в фазу 0 (безопасность
и квоты при малом объёме), Evidence — раньше Context Fabric (без доказательств
нельзя проверить, что новый контекст лучше), multi-repo оркестрация — сразу за
EngineeringChange (механизм change set уже есть).

```mermaid
flowchart LR
  P0["Ф0\nГраницы, SPI, Model Gateway"] --> P1["Ф1\nEngineeringChange\n+ WorkGraph"]
  P0 --> P3["Ф3\nAgentRuntime + Registry + Evals"]
  P1 --> P2["Ф2\nEvidence + xDLC"]
  P1 --> P4["Ф4\nMulti-repo orchestration"]
  P2 --> P5["Ф5\nContext Fabric"]
  P3 --> P5
  P2 --> P6["Ф6\nExecution Fabric"]
  P5 --> P7["Ф7\nKnowledge Supply Chain"]
  P4 --> P8["Ф8\nMulti-agent по WorkGraph"]
  P6 --> P8
  P8 --> P9["Ф9\nClosed-loop delivery"]
  P7 --> P9
```

| Фаза | Цель | Зависит от | Архитектурные изменения | Шаги миграции | Exit criteria | Риски |
|---|---|---|---|---|---|---|
| **Ф0 Границы, SPI, Model Gateway** | Сделать заявленные SPI живыми; убрать ключи из worker'а | — | `model-gateway` deployable; ядро admission и ledger вынесено из `apps/server` в crate Model-контекста (первый срез ADR-V2-005, полный раздел `metadata` вне Ф0); `ModelAdapter` получает первого production-вызывающего (gateway); `xtask lint-deps` по таблице контекстов и `lint-spi`; удалён `GitProviderAdapter` | пять срезов S1–S5 (раздел 24.1): уборка; gateway-проброс (shadow); gateway принуждает, включая `output_cap_parameter` (решение 3 `model-deployment-token-budget`); cutover и отзыв ключа; доказательства и эксплуатация | worker не имеет ключа провайдера (тест: Job без ключа выполняет run через gateway; при обходе gateway — отказ); квота исполняется на gateway (тест с двумя исполнителями, red при отключении резерва) | задержка стрима через gateway (hop измерен в spike 2.2: < 1 мс TTFT p50; открыта стоимость проверки grant); регресс квот при переносе; `worker.rs` и `controller/lib.rs` — горячая зона |
| **Ф1 EngineeringChange + WorkGraph** | Change — область действия | Ф0 (границы) | `spec_change` → EngineeringChange; WorkPackage с ResourceRef и контрактом; nullable `repo_id` у run/task/context | additive-миграции; новые run'ы заполняют `work_package_id`; MCP-инструменты принимают change/package | один change на 3 репозитория: один граф, пакеты в разных репо, run'ы ссылаются на пакеты; старые run'ы читаются; adopt и proposal adoption не копируют задачу в чужой репозиторий (red-тест по сценарию spike'а 2.4, раздел 7.5) | дубли задач при сведении `agent_task`/`spec_change_task` |
| **Ф2 Evidence + xDLC** | Переходы только по доказательствам; процесс над change | Ф1; приёмка workbench 5.1 | индекс `evidence`; адаптация производителей; снятие D3; `TransitionRule.requires` | существующие таблицы пишут Evidence; execution ↔ EngineeringChange | вопрос «почему разрешено» отвечает API-запросом на реальном change; `agent.reported` не продвигает стадию (red-тест) | Evidence-дубли с check runs; производительность обхода |
| **Ф3 AgentRuntime + Registry + Evals** | Runtime заменяем; агенты версионируются и проверяются | Ф0 | `AgentRuntime` SPI; `PlatformLoopRuntime`, `ExternalHarnessRuntime`; AgentDefinition YAML + lifecycle; eval runner | loop из `worker.rs` за SPI без изменения поведения; Rig spike | contract-тест SPI проходит на двух реализациях; новая версия AgentDefinition не попадает в production без `eval.passed` | eval-наборы слишком малы, чтобы различать версии |
| **Ф4 Multi-repo orchestration** | WorkGraph исполняется по нескольким репозиториям согласованно | Ф1 | change set из workspace для любого EngineeringChange; согласованное слияние | обобщение `open_change_set` | реальный change на 3 репозитория доходит до трёх MR со связью и общим gate | частичное слияние |
| **Ф5 Context Fabric** | Контекст компилируется, а не ищется | Ф2, Ф3 | Context Compiler; knowledge-workers; `KnowledgeStore`/`GraphStore` SPI; граф в Postgres | перенос индексаторов из server; ContextPackage v2 | A/B на eval-наборе: компилированный контекст не хуже текущего по успеху и дешевле по токенам; ACL adversarial suite | качество не растёт; стоимость ingestion |
| **Ф6 Execution Fabric** | Scheduler выбирает цель | Ф2 | `ExecutionProvider`; GPU pool; workstation runner (pull) | существующий Job за SPI | один WorkPackage исполняется на k8s и на workstation с одинаковыми Evidence | безопасность workstation-целей |
| **Ф7 Knowledge Supply Chain** | Внешние знания в закрытом контуре | Ф5 | DMZ acquisition; Knowledge Artifact; registry; провайдеры (Context7 как один из них) | зеркалирование документации по версиям зависимостей из `Cargo.lock`/`package.json` | агент в air-gap получает документацию нужной версии библиотеки с provenance | prompt injection в документации |
| **Ф8 Multi-agent по WorkGraph** | Параллельные пакеты разными агентами | Ф4, Ф6 | параллельный dispatch пакетов; контракты пакетов как граница | — | параллельное исполнение не хуже последовательного по Evidence | конфликты в общих ресурсах |
| **Ф9 Closed-loop delivery** | ИФТ/НТ, runtime validation, rework автоматически | Ф7, Ф8 | стенды как ресурсы; runtime evidence | — | change проходит от спеки до runtime-верификации с human approval только на объявленных gates | автономные изменения production — вне Ф9 |

**Поправка к строке Ф1 (2026-10-20).** Ф1 разрезана на Ф1a (`task-resource-binding`, выполнена: привязка строки к
репозиторию, рёбра между репозиториями, отказ до первой задачи) и Ф1b (`engineering-change`, решения D1–D6
принято 2026-10-20): единое чтение графа change'а, проверка графа до создания задач, версия графа. Контракт пакета,
`ResourceRef` не-репозиториев и nullable `repo_id` из этой строки в Ф1b не входят и вводятся вместе с потребителем
(Ф2, Ф6). Упоминания `work_package_id` в других разделах (ключи Evidence и grant'ов) читаются как `agent_task.id`.
Реализация Ф1b — после приёмки workbench 5.1 (AV2-D7, D6).

**Состояние Ф2 (2026-10-29).** Ф2 режется на срезы, каждый — отдельный change со своими REQ-ID. Выполнены и в архиве:
`evidence-graph` (индекс Evidence и digest), `evidence-gated-transitions` (`requires` у переходов, ответ «почему разрешён
переход»), `evidence-producers` (`dev_verification.completed` и `review.submitted`), `lifecycle-test` (сценарии рядом с
определением, входят в `make lint`), `condition-to-requires` (метка перехода согласована с `requires`) и
`checks-by-check-runs` (`checks_passed` ждёт `check_passed` по контекстам `architecture/conformance` и `spec/traceability`,
а не `validation_passed`: стадия `checks` не пишет `validation.completed`). `release-why-allowed` (один ответ
«почему change слит» по REST, MCP и в UI, приёмка на стенде 2026-10-29). Решение RWA-D2 меняет формулировку раздела 15: вопрос «почему разрешено» отвечает
сводом по переходам и `agent_provenance` известной глубины, без рёбер между строками Evidence и без `WITH RECURSIVE`. Не сделано:
виды Evidence для `specification_approved`, `human_acceptance`, `archived`; живой запуск схемы 2 через три перехода (нужен
настоящий Explore). Сводка — `openspec/project.md`, строка `architecture-v2`.

### 24.1 Состав Ф0 (согласован 2026-10-15)

Основа — проверка кода `master` `a2689a976` и четыре решения пользователя.

**Решения пользователя 2026-10-15** (все четыре — рекомендованные варианты):

| Вопрос | Решение |
|---|---|
| Токен сессии для gateway | существующий run grant (PAT с `agent_scope`, сроком и отзывом, `auth::pat`); нового механизма токенов нет |
| Хранилища ключей после cutover | только `platform`; ключи в k8s Secret вне платформы переносятся в хранилище платформы |
| Раскол `metadata` в Ф0 | только ядро Model (admission, ledger для gateway); остальное — в фазах, которые его касаются |
| token-budget 2.4 («ключ выдаётся только при допущенном запросе») | **исправлено 2026-10-15:** решение «заменена, не строить» принято на неверной предпосылке: задача уже выполнена и слита (commit `7d91af0c7`, 2026-10-07; платформа показывает `done`). Gateway и отзыв ключа (S4) убирают этот промежуточный механизм. 5.1 и 5.2 доказываются сейчас на текущем механизме, затем повторяются на gateway (решение пользователя 2026-10-15) |

**Что показала проверка кода** (основа срезов):

- Handler admission (`apps/server/src/agent_runs.rs:1210`) тонкий: он вызывает репозитории
  `metadata` (`model_catalog`, `agent_runs`: ledger, `breaker_gate`), поэтому ядро
  выносится в crate, а не переписывается.
- Worker сегодня сам делает admit → вызов модели → report
  (`managed_model_turn_for`, `apps/agent-controller/src/worker.rs`). Эту кооперативную часть
  gateway переносит на путь вызова.
- Ключ кладёт в run Secret controller, получив его от платформы
  (`apps/agent-controller/src/lib.rs:1158`, только для хранилища `platform`) — это точка
  отзыва.
- Worker строит сырой JSON и держит режим `ollama-json-content`, `tls_insecure`,
  read-timeout, поэтому на `ModelAdapter` его не переписываем: gateway становится первым
  production-вызывающим `ModelAdapter`.

| Срез | Что входит | Зависит от |
|---|---|---|
| **S1 уборка** (малый, worker не трогает) | удалить `GitProviderAdapter`; `xtask lint-deps` по таблице «контекст → допустимые зависимости» с текущими правилами как строками; `xtask lint-spi` со списком исключений (`AgentHarnessAdapter` → Ф3, `ObservabilityAdapter` → Ф2) | — |
| **S2 gateway-проброс** (средний) | приложение `model-gateway`; проверка run grant; deployment и ключ из хранилища `platform`; проброс стрима байтами (как в spike 2.2); `ModelAdapter` получает первого вызывающего и особенности провайдеров (private CA, read-timeout, имя параметра лимита); worker включается флагом; режим **shadow**: worker сам делает admit/report, gateway меряет и сверяет usage | S1 |
| **S3 gateway принуждает** (большой) | ядро admission и ledger в crate Model-контекста; admit и report на пути вызова; usage из SSE; обрыв потока даёт unknown (R6); advisor-deployment на каждый запрос; `output_cap_parameter` (поле карточки, UI, подмена имени); диагностика `model_verify` через gateway | S2; фикс token-budget 6.1 |
| **S4 cutover** (средний) | controller не кладёт ключ в run Secret; endpoint выдачи ключа убирается; worker не вызывает admit/report; правило для смешанных версий; для endpoint без аутентификации — NetworkPolicy | S3; для keyless-endpoint на стенде — CNI с NetworkPolicy (G4) |
| **S5 доказательства и эксплуатация** (средний) | два реальных конкурентных исполнителя (бывшая token-budget 5.1); crash/retry (бывшая 5.2); манифесты (Deployment, readiness, SA/RBAC); раздел `docs/ru/manual` | S3, S4 |

**Вне Ф0:** полный раскол `metadata`, `AgentRuntime` (Ф3), Context Fabric, Identity Broker
(Ф1).

**Связь с `model-deployment-token-budget` (исправлено 2026-10-15 по сверке с платформой и
кодом).** Первая версия этого раздела считала 2.4 отменённой и не построенной; это было
неверно, я опирался на устаревшую таблицу статусов в `tasks.md` того change'а. На самом деле
2.4, 3.5, 4.2 и 6.1 выполнены на платформе, а 2.4 слита (commit `7d91af0c7`, 2026-10-07): при
включённой квоте ключ модели выдаётся только run'у с живым допущенным резервом
(`model_credential`, `apps/server/src/model_catalog.rs`). Этот механизм останавливает
worker'а, который вообще не вызывает admit; worker, допустивший запрос, получает ключ и может
обратиться к провайдеру мимо учёта. Gateway закрывает это полностью, а срез S4 убирает
механизм вместе с endpoint'ом выдачи ключа. Открыты 5.1 (не заблокирована) и 5.2 (ждёт 5.1). **Решение
пользователя 2026-10-15 (повторное, по рекомендации):** доказать их сейчас на текущем
механизме в `model-deployment-token-budget`, а затем повторить на gateway в срезе S5;
решение 4 от 2026-10-15 в части 5.1 и 5.2 отменено этим ответом.

**Что остаётся открытым для change Ф0:** точная схема режима для смешанных версий worker'а
(S4); границы crate Model-контекста; где лежит конфигурация gateway (адреса upstream берутся
из каталога); порядок S4 с владельцем критического пути, так как `worker.rs` и
`controller/lib.rs` — горячая зона.

---

## 25. Risks and Trade-offs

| Риск / компромисс | Влияние | Митигация |
|---|---|---|
| Миграция `repo_id` → change/package затронет большинство агентских таблиц и MCP | высокое | additive, nullable, по срезам; совместимость старых инструментов |
| Gateway добавляет hop и точку отказа на пути каждого model call | среднее → низкое для задержки | spike 2.2: hop со стримингом добавляет к TTFT < 1 мс p50 и ≤ 10 мс p95 (`evidence/2.2-gateway-latency.md`); стоимость поиска сессии и admission на gateway — замер в Ф0; точка отказа — stateless, N реплик |
| Разделение `metadata` — большой рефакторинг без видимой пользователю ценности | среднее | делать по контексту, вместе с фазами, которые его трогают; линт включать постепенно |
| Postgres-first для векторов и графа может упереться в предел | среднее | SPI + триггеры пересмотра; spike-бенчмарк на реальном корпусе в Ф5 |
| Эволюция product_process вместо workflow engine — ручная durable-логика | среднее | триггер пересмотра Temporal |
| Evals могут не различать версии агентов (малые наборы, недетерминизм) | высокое для AgentOps | replay исторических changes как набор; несколько прогонов; не блокировать production, пока набор не доказал различимость |
| BYOH harness вне gateway | среднее | сеть в закрытом контуре; R2 self-report |
| v2 отвлекает от закрытия MVP | высокое | AV2-D7; Ф0 параллельно MVP, Ф2 после 5.1 |
| Документ сам может устареть, как устарел §4.13 (дефолтные модели и `InferenceProvider`) | среднее | ADR по каждому решению; `ARCHITECTURE.md` обновляется по фазам (§6 принципов) |

---

## 26. Architecture Decision Records that should be created

| ADR | Решение | Фаза |
|---|---|---|
| ADR-V2-001 | Область действия агента — EngineeringChange + WorkPackage, `repo_id` — ресурс | Ф1 |
| ADR-V2-002 | EngineeringChange — эволюция `spec_change`, не новая сущность | Ф1 |
| ADR-V2-003 | Model Gateway — единственный держатель ключей и egress к моделям — **оформлен:** `adr/ADR-V2-003-model-gateway.md` | Ф0 |
| ADR-V2-004 | SPI вводится только с первой реализацией и contract-тестом; удаление мёртвых SPI — **оформлен:** `adr/ADR-V2-004-spi-with-first-implementation.md` | Ф0 |
| ADR-V2-005 | Bounded contexts и правило зависимостей crate'ов; разделение `metadata` — **оформлен:** `adr/ADR-V2-005-bounded-contexts.md` | Ф0 |
| ADR-V2-006 | Modular monolith control plane; критерии выноса процесса (`knowledge-workers` условно) — **оформлен:** `adr/ADR-V2-006-deployables.md` | Ф0 |
| ADR-V2-007 | Evidence — неизменяемые attestation'ы (in-toto-совместимые); переходы только по Evidence | Ф2 |
| ADR-V2-008 | xDLC — эволюция product_process; конечный реестр примитивов; критерий пересмотра workflow engine | Ф2 |
| ADR-V2-009 | `AgentRuntime` SPI; собственный loop первым; Rig — вторая реализация после eval-сравнения (spike 2.5) | Ф3 |
| ADR-V2-010 | AgentDefinition в Git, lifecycle и eval gate | Ф3 |
| ADR-V2-011 | Postgres/pgvector для векторов и графа до измеренного предела; триггеры | Ф5 |
| ADR-V2-012 | Promotion знаний через MR | Ф5 |
| ADR-V2-013 | Trust zones и сетевая модель; NetworkPolicy обязательна | Ф0/Ф6 |
| ADR-V2-014 | Agent identity: токен агента выпускает Identity Broker платформы (token exchange Keycloak не выражает агента, spike 2.3), неизменяемый CapabilitySet, ABAC | Ф1 |
| ADR-V2-015 | Knowledge Artifact и DMZ acquisition | Ф7 |
| ADR-V2-016 | Внешние Git-хостинги вне v2; удаление `GitProviderAdapter` (AV2-D3 = B) | Ф0 |
| ADR-V2-017 | Удаление in-house Pipeline Engine из целевой архитектуры — **оформлен:** `adr/ADR-V2-017-no-inhouse-pipeline-engine.md` | Ф0 |

ADR лежат файлами в `adr/` этого change'а (change Ф0 ещё не создан, поэтому не в его
design.md) и записываются как `decision_record` на MR, который их вносит. Статус «оформлен»
означает, что текст написан и ждёт ревью; решения AV2-D1…D12, на которых он стоит,
приняты пользователем, а детали механизма — нет. ADR фаз Ф1–Ф7 пишутся при
проектировании своей фазы, а не заранее.

---

## 27. Решения пользователя

Все двенадцать решений приняты пользователем 2026-10-15. AV2-D8 принят после
отдельного разбора (раздел 9.2a), AV2-D11 — вариант пользователя с
приёмочным условием (раздел 10.3). Остальные — по рекомендации. Изменение
любого решения требует нового факта и явного design-ревью.

| № | Решение | Принято | Следствие |
|---|---|---|---|
| **AV2-D1** | Вердикт по гипотезе | **A**: подтверждено с поправкой — центр EngineeringChange, Git — source of truth и ресурс | основа всех фаз |
| **AV2-D2** | EngineeringChange | **A**: эволюция `spec_change`, одно понятие change'а | Ф1 расширяет `spec_change` |
| **AV2-D3** | Внешние Git-хостинги | **B**: только собственный хостинг (+ mirror'ы); `GitProviderAdapter` удаляется | вернуться отдельным решением при первом заказчике |
| **AV2-D4** | Model Gateway | **A**: обязателен для всех managed-вызовов, прямой вызов невозможен | Ф0: enforce после shadow, отзыв ключей у worker'а |
| **AV2-D5** | Хранилища знаний | **A**: Postgres/pgvector + tantivy до измеренного предела | Qdrant/LanceDB/HelixDB — по триггерам раздела 12 |
| **AV2-D6** | xDLC engine | **A**: эволюция product_process | Temporal — по триггеру раздела 14 |
| **AV2-D7** | Порядок относительно MVP | **A**: Ф0 параллельно с закрытием MVP; Ф1–Ф2 после приёмки workbench 5.1 | MVP-путь не останавливается |
| **AV2-D8** | Agent runtime | **A**: свой loop за `AgentRuntime` первым; Rig — spike с тремя условиями | раздел 9.2a |
| **AV2-D9** | Engineering Knowledge Graph | **A**: Postgres (узлы/рёбра + рекурсивные CTE) | — |
| **AV2-D10** | Подпись Evidence | **A**: формат in-toto сейчас, подпись в Ф6+ | — |
| **AV2-D11** | Локальный сервинг | **B**: mistral.rs, с приёмочным прогоном; fallback vLLM | раздел 10.3 |
| **AV2-D12** | Workstation как execution target | **A**: DESIGN NOW / IMPLEMENT LATER (Ф6), pull-модель | — |

### Известные дефекты, найденные при анализе (не покрыты тестом)

- **Подтверждено прогоном (spike 2.1, 2026-10-15); решено реализовать в
  Model Gateway в Ф0 (решение пользователя 2026-10-15, вариант B):** решение 3
  `model-deployment-token-budget` (`output_cap_parameter`) не реализовано, и
  задачи на него в `tasks.md` этого change'а нет. Worker отправляет
  допущенный лимит только как `max_tokens` (`apps/agent-controller/src/worker.rs:876`
  на `1194190a0`). Каталог отвергает поле `output_cap_parameter` как
  неизвестное (`crates/metadata/src/model_catalog.rs:147`,
  `deny_unknown_fields`). Подробности и следствия —
  `evidence/2.1-output-cap.md`.
- `ARCHITECTURE.md` §4.13 называет дефолтом «Claude Sonnet 5 / Opus 4.8» и
  `InferenceProvider`, которого нет в коде: целевой документ разошёлся с
  кодом (нарушение `IMPLEMENTATION_PRINCIPLES.md` §6). **Исправлено задачей 3.2**
  (2026-10-15): трейт и дефолтные модели убраны из §4.13 и §5.
- Стенд не применяет NetworkPolicy (G4): любая сетевая изоляция агентских
  Job'ов на стенде не доказана.

---

## 34. Overengineering control: NEEDED NOW / DESIGN NOW / EXPERIMENT / DO NOT BUILD YET

(Номер раздела совпадает с пунктом постановки.)

| Категория | Что |
|---|---|
| **NEEDED NOW** | Model Gateway (enforce); `ModelAdapter` как единственный клиент; разделение `metadata` по контекстам; EngineeringChange/WorkPackage как область действия; Evidence-индекс поверх существующих источников; снятие D3; `AgentRuntime` с двумя реализациями (platform loop, external harness); группы MCP-инструментов; NetworkPolicy на стенде |
| **DESIGN NOW / IMPLEMENT LATER** | Context Compiler v2; Engineering Knowledge Graph в Postgres; Knowledge Supply Chain и DMZ; workstation runner; GPU pool; подпись Evidence; episodic memory; RemoteRuntime |
| **EXPERIMENT** | Rig как вторая `AgentRuntime`: условия выполнены (spike 2.5), реализация и eval-сравнение — Ф3; приёмочный прогон mistral.rs (раздел 10.3); фильтрованный recall pgvector на реальном корпусе; tree-sitter chunking; replay исторических changes как eval-набор; in-toto совместимость |
| **DO NOT BUILD YET** | multi-agent чат и A2A (триггер: WorkGraph с ≥2 параллельными пакетами работает надёжно по Evidence); отдельная vector DB (триггер раздела 12); графовая БД (триггер раздела 12); ML training, Burn, Linfa (триггер: появилась задача обучения, которую нельзя решить промптом/выбором модели); сложный model routing (триггер: >3 классов моделей с разной стоимостью и измеренная экономия); автономные production-изменения (триггер: только с отдельным xDLC с human approval и runtime evidence, вне v2); in-house pipeline engine; Memvid |

---

## Пометка при архивации (2026-11-12)

Change архивируется по решению PDD-D17 (`openspec/changes/proof-driven-delivery/design.md`):
дорожная карта этого документа (раздел 24, фазы Ф1 и далее) заменена планом
`proof-driven-delivery`. Решения AV2-D1…D12 остаются в силе. Задача 2.6 (приёмочный прогон
mistral.rs на GPU) отложена пользователем 2026-10-15 и не выполнена. Дельты спецификаций у
change'а нет, поэтому в `openspec/specs/` из него ничего не сливается.
