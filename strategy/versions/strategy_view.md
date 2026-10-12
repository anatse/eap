Привет. Да — и после того как я посмотрел, куда за 2025–2026 годы пришли GitHub, GitLab, OpenAI, Google/DORA и стандарты вокруг MCP/A2A, я бы сказал: **ваше направление в целом совпадает с тем, куда сейчас начинает двигаться корпоративная разработка**. Причём вы уже описываете не очередной coding assistant, а следующий архитектурный слой.

Самое важное: я бы перестал концептуально называть вашу систему «Git-хранилищем с MCP». Git в ней — важнейший фундамент, но продукт получается значительно больше. Я бы называл этот класс систем **Agentic SDLC Platform / AI Engineering Control Plane**.

## 1. Как я вижу эволюцию

На мой взгляд, сейчас складывается примерно такая модель зрелости:

| Уровень                        | Что происходит                                                                             | Типичный пример                            |
| ------------------------------ | ------------------------------------------------------------------------------------------ | ------------------------------------------ |
| 0. AI Assistant                | autocomplete, chat, explain code                                                           | старый Copilot                             |
| 1. Agentic IDE                 | агент имеет terminal, tools, MCP, skills                                                   | Cursor, Claude Code, Codex CLI, Gemini CLI |
| 2. Agent Harness               | SDD, AGENTS.md, OpenSpec, skills, rules, subagents                                         | современные IDE/CLI harness                |
| **3. Agentic SDLC Platform**   | агенты работают не на пользователя, а **на организацию / проект / lifecycle**              | GitHub/GitLab начинают двигаться сюда      |
| **4. Enterprise Agent Fabric** | общий context, policies, MCP, A2A, multi-agent, distributed execution                      | формируется сейчас                         |
| 5. Autonomous Software Factory | задача → анализ → изменение N репозиториев → build → test → deploy → validation → evidence | следующий этап                             |

**Ваше текущее описание я бы поместил примерно между уровнями 3 и 4.**

Это уже очень существенная разница.

---

# 2. Ваш основной тезис подтверждается рынком

GitHub уже сделал централизованный AI Controls layer: организация управляет cloud agents, custom agents, MCP servers, политиками и аудитом agent sessions. При этом GitHub отдельно отмечает интересную вещь: **локальные агенты Visual Studio Code через этот механизм вообще не управляются**. То есть проблема, которую вы описали — fragmentation локальных agent harness — вполне реальна даже у крупнейших игроков. ([GitHub Docs][1])

GitLab пошёл ещё ближе к вашей модели. Duo Agent Platform позиционируется уже не как «помощник программиста», а как orchestration layer поверх всего software lifecycle: planning → implementation → security → review → delivery. Причём GitLab прямо говорит о параллельной работе специализированных агентов. ([GitLab][2])

OpenAI в своём эксперименте Harness Engineering формулирует почти ту же смену парадигмы:

> люди определяют намерение и строят среду/feedback loops, агенты выполняют работу.

То есть важным становится уже не умение программиста хорошо промптить модель, а качество **environment + context + specification + validation loop**, предоставленного агенту. ([OpenAI][3])

А в Cisco эта модель уже применяется к большим взаимосвязанным multi-repository codebases и enterprise governance — то есть проблема давно вышла за пределы «AI пишет функцию в IDE». ([OpenAI][4])

Поэтому ваш переход:

**Developer → AI tool**

к

**Organization → Agent Platform → Agents → SDLC**

я считаю правильным направлением.

---

# 3. И здесь возникает ещё более интересная вещь

Главным активом предприятия постепенно становится **не модель**.

Модели заменяемы.

Сегодня одна лучше пишет Rust, завтра другая лучше делает architecture review. GitLab уже поддерживает выбор разных моделей и self-hosted model backends. MCP позволяет отвязать tools от конкретной модели. ([GitLab Docs][5])

Настоящие корпоративные активы становятся другими:

| Актив          | Почему он важен                                |
| -------------- | ---------------------------------------------- |
| Context        | знания о системах и организации                |
| Tools          | что агент реально умеет делать                 |
| Policies       | что ему разрешено                              |
| xDLC           | как организация делает изменения               |
| Evals          | как понять, способен ли агент выполнить задачу |
| Feedback loops | build/test/security/deploy/runtime             |
| History        | предыдущие решения и результаты                |
| Identity       | кто именно совершил действие                   |
| Evidence       | почему изменение можно выпустить               |

Это сильно меняет взгляд на архитектуру.

**LLM — это CPU.**

А ваша платформа — условно **операционная система для engineering agents**.

---

# 4. Поэтому я бы немного изменил архитектурный центр вашей системы

Я бы **не делал Git архитектурным центром всей платформы**.

Git должен остаться source of truth для кода, specs и части конфигурации.

Но над ним необходимо ввести самостоятельную сущность, условно:

### Engineering Change / Work Package

Например:

```text
EngineeringChange EC-18427

Requirement
 └─ Specification
     ├─ repo-a
     │   ├─ branch/worktree
     │   ├─ agent sessions
     │   └─ commits
     │
     ├─ repo-b
     │   ├─ branch/worktree
     │   └─ commits
     │
     └─ repo-c
         └─ configuration

Validation
 ├─ build
 ├─ unit tests
 ├─ integration tests
 ├─ security
 ├─ architecture checks
 └─ acceptance criteria

Deployment
 ├─ DEV
 ├─ TEST
 └─ PROD

Evidence
 ├─ requirements satisfied
 ├─ tests
 ├─ reviews
 └─ approvals
```

Именно **EngineeringChange**, а не repository, становится unit of work для AI.

Это очень важно для крупных систем.

Потому что практически любая серьёзная корпоративная feature может затрагивать:

```text
backend
frontend
database
deployment repo
helm
terraform
documentation
API gateway
Kafka schemas
tests
```

И обычная repo-centric agent architecture начинает ломаться.

---

# 5. Целевая архитектура, которую я бы строил

Я вижу её примерно так:

```text
                    ┌─────────────────────┐
                    │ Human / System Goal │
                    └──────────┬──────────┘
                               │
                    ┌──────────▼──────────┐
                    │ Engineering Change  │
                    │   / Specification   │
                    └──────────┬──────────┘
                               │
               ┌───────────────▼────────────────┐
               │      AI SDLC CONTROL PLANE    │
               │                                │
               │ Planner      xDLC Engine      │
               │ Agent Reg.   Policy Engine    │
               │ Model Router Context Builder  │
               │ Scheduler    Audit / Cost     │
               └───────┬───────────────┬────────┘
                       │               │
              MCP      │               │ A2A
                       │               │
        ┌──────────────▼───┐     ┌────▼───────────┐
        │ Enterprise Tools │     │ Agent Fabric   │
        │                  │     │                │
        │ Git              │     │ Architect      │
        │ CI/CD            │     │ Developer      │
        │ Jira             │     │ QA             │
        │ DB               │     │ Security       │
        │ Kubernetes       │     │ DevOps         │
        │ Artifacts        │     │ Reviewer       │
        │ Observability    │     │ Research       │
        └──────────────────┘     └────────────────┘

                ┌─────────────────────────────┐
                │       CONTEXT FABRIC        │
                │                             │
                │ source code                 │
                │ docs / ADR                  │
                │ APIs / schemas              │
                │ dependency docs             │
                │ incidents                   │
                │ standards                   │
                │ architecture graph          │
                │ previous changes            │
                └─────────────────────────────┘

                ┌─────────────────────────────┐
                │ EXECUTION FABRIC            │
                │                             │
                │ Worktree sandbox            │
                │ CI runner                   │
                │ Kubernetes executor         │
                │ Developer workstation       │
                │ GPU inference cluster       │
                │ Ephemeral environments      │
                └─────────────────────────────┘
```

И здесь есть принципиальный момент.

## Centralized Control ≠ Centralized Execution

Вы совершенно правильно заметили проблему ресурсов.

Но scheduler может выбрать:

```text
Task
 ↓
Policy/Planner
 ↓
Execution target
 ├── developer workstation
 ├── project runner
 ├── CPU Kubernetes pool
 ├── GPU Kubernetes pool
 ├── secure isolated runner
 └── external approved inference
```

То есть orchestration централизован, а compute — **федеративный**.

Это, по-моему, будет оптимальной enterprise architecture.

---

# 6. Самая важная подсистема для закрытого контура — не LLM

А **Context Supply Chain**.

Вы совершенно правильно на неё указали.

Сегодня разработчик может спросить Claude/Codex:

> Как использовать последнюю версию crate X?

и агент пойдёт искать документацию.

Air-gapped agent этого сделать не может.

Но я бы категорически не решал проблему предоставлением агентам обычного интернет-доступа.

Лучше построить:

# External Knowledge Gateway

```text
                   INTERNET
                      │
             ┌────────▼────────┐
             │ Knowledge DMZ   │
             │                 │
             │ Docs crawler    │
             │ Package sync    │
             │ CVE feeds       │
             │ Web retrieval   │
             │ API specs       │
             └────────┬────────┘
                      │
               scan / validate
                      │
              classify / sign
                      │
                  snapshot
                      │
             ┌────────▼─────────┐
             │ Internal Context │
             │     Fabric       │
             └──────────────────┘
```

Причём это должен быть не просто RAG.

Каждый fragment контекста должен иметь примерно:

```yaml
source: docs.rs/tokio
version: 1.48
retrieved_at: ...
valid_until: ...
trust: vendor
classification: public
digest: ...
license: MIT
```

То есть агент должен знать не только **что написано**, но ещё:

> откуда это взялось, насколько источник доверенный и к какой версии относится.

---

# 7. Context7 здесь уже можно использовать

Что интересно: Context7 сейчас уже имеет on-premise deployment и может работать с OpenAI-compatible локальным endpoint, GitHub/GitLab repositories и локально хранимой конфигурацией. Enterprise-версия также позволяет отключить public docs и использовать только внутренние источники. ([Context7][6])

То есть можно достаточно быстро получить:

```text
Agent
   │ MCP
   ▼
Internal Context7
   │
   ├── company docs
   ├── internal libraries
   ├── architecture docs
   └── mirrored external docs
```

Но стратегически я бы **не делал Context7 ядром**.

Сделал бы API:

```text
Knowledge Provider
```

и реализации:

```text
Context7Provider
DocsMirrorProvider
SourceCodeProvider
OpenAPIProvider
ConfluenceProvider
InternetBrokerProvider
```

Чтобы через два года вы могли заменить Context7, не меняя платформу.

---

# 8. MCP + A2A фактически превращаются в стандартный enterprise agent stack

За последний год здесь произошёл очень важный сдвиг.

MCP был передан в Agentic AI Foundation под Linux Foundation; туда же попал AGENTS.md. MCP уже поддерживается огромным количеством платформ. ([Anthropic][7])

А A2A дошёл до production-ready 1.0 и используется для agent-to-agent взаимодействия. Сам проект очень удачно сейчас формулирует разделение:

```text
MCP = Agent ↔ Tool/Data

A2A = Agent ↔ Agent
```

([A2A Protocol][8])

И это ровно то разделение, которое я рекомендовал бы принять у вас.

Причём MCP уже движется именно в enterprise-направлении: появилась Enterprise-Managed Authorization, централизованная авторизация через IdP; последняя спецификация также усилила security и масштабируемость протокола. ([Model Context Protocol Blog][9])

Поэтому я бы **не разрабатывал свой wire protocol для агентов**.

Использовал бы:

```text
Tools     → MCP
Agents    → A2A
Repo instructions → AGENTS.md + ваши SDD/xDLC extensions
```

---

# 9. Но я бы добавил ещё один фундаментальный слой: Agent Identity

Сегодня часто делают:

```text
agent → token пользователя → система
```

На мой взгляд, для enterprise это тупиковая ветка.

Нужно:

```text
Human
  │
  delegates
  ▼
Agent Identity
  │
  ├── task = EC-18427
  ├── role = developer-agent
  ├── repo = billing
  ├── expiration = 40 min
  └── allowed actions
```

Например:

```text
read source      YES
create branch    YES
push             YES
create MR        YES
merge            NO
deploy DEV       YES
deploy PROD      NO
read prod DB     NO
```

И всё действие:

```text
human → agent → tool
```

должно оставлять provenance chain.

Через некоторое время это станет настолько же естественно, насколько сейчас IAM для service accounts.

---

# 10. Следующий крупный компонент — Policy-driven xDLC

Здесь у вас, на мой взгляд, может появиться сильное конкурентное преимущество.

Не:

```text
AI agent writes code
```

а:

```text
Goal
  ↓
SDD
  ↓
Architecture
  ↓
Implementation Plan
  ↓
Implementation
  ↓
Build
  ↓
Tests
  ↓
Security
  ↓
Deploy
  ↓
Runtime validation
  ↓
Release
```

Причём lifecycle должен быть **декларативным**.

Например условно:

```yaml
lifecycle: backend-change

stages:

  - specification

  - architecture:
      when:
        complexity: high

  - implementation

  - validation:
      require:
        - build
        - unit-tests
        - integration-tests

  - security:
      when:
        risk: [high, critical]

  - deploy:
      environment: test

  - runtime-validation

  - approval:
      when:
        environment: production
```

А агент не сам решает:

> «пожалуй, теперь пора задеплоить».

Он находится в lifecycle state machine.

Это существенно безопаснее.

---

# 11. При этом xDLC не должен означать жёсткий waterfall

Это важно.

AI делает некоторые традиционные стадии очень дешёвыми.

Можно несколько раз пройти:

```text
Spec
 ↓
implement
 ↓
test
 ↓
discover problem
 ↓
update spec
 ↓
implement
 ↓
test
```

поэтому я бы проектировал xDLC как **graph/state machine**, а не sequence.

И Evidence становится первой сущностью класса:

```text
StageTransition:
    implementation -> validated

requires:
    build.success
    unit.coverage > X
    integration.success
    security.no_critical
```

---

# 12. Ваш build/validation pipeline — на самом деле критически важнее генерации

Это также подтверждается исследованиями DORA.

AI сейчас работает как **усилитель организации**: в хорошо устроенной engineering environment он значительно повышает результат, но в плохой системе просто быстрее создаёт bottlenecks и нестабильность. DORA особенно подчёркивает роль качественной internal developer platform как distribution/governance layer для AI. ([Dora][10])

В более раннем исследовании они даже обнаружили парадокс: AI улучшает локальную продуктивность разработчиков, но рост объёма изменений может ухудшать delivery stability, если не усилены testing/review/CI. ([Dora][11])

Поэтому:

> **для agentic engineering validation infrastructure важнее prompt engineering.**

Я бы вкладывал очень много именно сюда.

---

# 13. Какой roadmap я бы предложил вам сейчас

С учётом того, что уже реализовано, примерно такой.

| Период                | Цель                         | Главное                                                                        |
| --------------------- | ---------------------------- | ------------------------------------------------------------------------------ |
| **Q4 2026 – Q1 2027** | Agent Control Plane          | EngineeringChange, agent identity, centralized policies, audit, agent registry |
| **Q1–Q2 2027**        | Context Fabric               | repo graph, docs, ADR, API schemas, Context7/on-prem, dependency knowledge     |
| **Q2 2027**           | Secure Knowledge Gateway     | DMZ ingestion, package/doc mirrors, source trust, versioning, provenance       |
| **Q2–Q3 2027**        | xDLC Engine                  | declarative lifecycle, evidence, gates, reusable lifecycle templates           |
| **Q3 2027**           | Distributed Execution Fabric | central scheduler + remote runners/workstations/K8s                            |
| **Q3–Q4 2027**        | Multi-repository Changes     | EngineeringChange coordinating many repositories                               |
| **Q4 2027**           | Multi-agent Fabric           | A2A, planner → specialized agents, task delegation                             |
| **2028**              | Closed-loop delivery         | automatically deploy → observe → diagnose → fix → validate                     |
| **2028+**             | Autonomous Engineering       | humans primarily define goals, constraints and approvals                       |

Я бы при этом **не ставил задачей "убрать человека"**.

Стратегическая цель лучше звучит иначе:

> уменьшать количество human interventions, необходимых для перехода EngineeringChange из Goal в Production.

---

# 14. И KPI должны измениться

Не надо считать:

```text
tokens
number of prompts
generated LOC
AI acceptance rate
```

как основные показатели.

Лучше измерять:

| Метрика                      | Что показывает                   |
| ---------------------------- | -------------------------------- |
| Goal → Production Lead Time  | главный результат                |
| Human interventions / change | автономность                     |
| Agent task success rate      | надёжность                       |
| Retry rate                   | качество planning/context        |
| Validation pass rate         | качество результата              |
| Change failure rate          | реальное качество                |
| Mean agent cost/change       | экономика                        |
| Context retrieval success    | качество Context Fabric          |
| Human review time            | насколько агент облегчает работу |
| Rollback rate                | качество autonomy                |
| % xDLC automated             | зрелость платформы               |

Очень интересная метрика:

```text
Autonomous completion rate
```

то есть:

> сколько Engineering Changes от постановки до готового MR/стенда прошли без ручного вмешательства.

---

# 15. Где я вижу главный риск вашей текущей концепции

Не в мощности серверов.

И даже не в качестве моделей.

Главный риск — **слишком рано превратить вашу систему в собственный огромный monolithic AI framework**.

Я бы старался делать максимум вещей replaceable:

```text
Model        replaceable
Agent        replaceable
Harness      replaceable
Context7     replaceable
IDE          replaceable
CI engine    replaceable
LLM vendor   replaceable
```

А оставить своим IP:

```text
Engineering Change Model
Context Fabric
xDLC Engine
Policy
Orchestration
Evidence
Agent Identity
Evaluation
Enterprise integration
```

Именно здесь будет долгосрочная ценность.

---

# 16. На мой взгляд, рынок в итоге придёт примерно сюда

Сегодня:

```text
Developer
   ↓
Cursor / Claude Code / Codex
   ↓
Repository
```

Следующая стадия:

```text
Developer
        \
Product  \
          → Engineering Platform → agents
Architect/                      ↘
Security                         systems
                                  ↓
                              software
```

А затем:

```text
Business Goal
       ↓
Engineering Change
       ↓
AI SDLC Platform
       ↓
┌───────────┬──────────┬──────────┐
Architect  Developer   QA      Security
 Agent       Agent     Agent      Agent
└───────────┴──────────┴──────────┘
       ↓
multiple repositories
       ↓
build
       ↓
test
       ↓
deploy
       ↓
runtime validation
       ↓
evidence
       ↓
Human approval where required
```

То есть **разработчик перестаёт быть единственной точкой входа в software development system**.

Это, мне кажется, и есть главный стратегический сдвиг.

---

## И самое интересное: у вас может быть более сильная позиция именно из-за закрытого контура

На первый взгляд air-gap — недостаток.

Но для крупных enterprise/банков/госсектора это может стать **центральной особенностью продукта**.

GitLab в 2026 году уже отдельно продвигает fully offline Agent Platform: локальный AI Gateway, локальные модели, vLLM и отсутствие внешних API calls именно для regulated/air-gapped клиентов. ([GitLab][12])

То есть рынок явно признаёт такую архитектуру самостоятельным классом.

А ваша возможная дифференциация могла бы выглядеть так:

**Secure Agentic SDLC Platform for large multi-repository enterprise systems.**

Не IDE.

Не очередной agent framework.

Не очередной GitLab clone.

А **управляющий слой между требованиями, корпоративным SDLC, AI-агентами, репозиториями, инфраструктурой и production**.

И вот это уже выглядит как действительно сильная стратегическая идея.

Если развивать эту тему дальше, я бы следующим шагом разложил её в **полноценный Technology Strategy 2027–2029**: target architecture, maturity model L0–L5, Context Fabric, Secure Internet/Knowledge Gateway, Agent Runtime, xDLC engine, MCP/A2A architecture, multi-repo change model, GPU/compute strategy, security model и конкретный roadmap по кварталам. Это уже можно оформить как документ, который непосредственно станет основой архитектуры вашего проекта.

[1]: https://docs.github.com/en/copilot/concepts/enterprise/agent-management?utm_source=chatgpt.com "Agent management for enterprises - GitHub Docs"
[2]: https://about.gitlab.com/press/releases/2026-01-15-gitlab-announces-duo-agent-platform-general-availability/?utm_source=chatgpt.com "GitLab Announces the General Availability of GitLab Duo Agent Platform"
[3]: https://openai.com/index/harness-engineering/?utm_source=chatgpt.com "Harness engineering: leveraging Codex in an agent-first world | OpenAI"
[4]: https://openai.com/index/cisco/?utm_source=chatgpt.com "Cisco and OpenAI redefine enterprise engineering with Codex | OpenAI"
[5]: https://docs.gitlab.com/administration/gitlab_duo_self_hosted/supported_models_and_hardware_requirements/?utm_source=chatgpt.com "Models and hardware requirements | GitLab Docs"
[6]: https://context7.com/docs/enterprise/on-premise?utm_source=chatgpt.com "On-Premise Deployment - Context7 MCP"
[7]: https://www.anthropic.com/news/donating-the-model-context-protocol-and-establishing-of-the-agentic-ai-foundation?_bhlid=caa6443921c6107d9d501a61d2bae331637a5447&utm_source=chatgpt.com "Donating MCP to the Agentic AI Foundation \ Anthropic"
[8]: https://a2a-protocol.org/dev/blog/2026/03/12/a2a-protocol-ships-v10-production-ready-standard-for-agent-to-agent-communication/?utm_source=chatgpt.com "A2A Protocol Ships v1.0: Production-Ready Standard for Agent-to-Agent Communication - A2A Protocol"
[9]: https://blog.modelcontextprotocol.io/posts/enterprise-managed-auth/?utm_source=chatgpt.com "Enterprise-Managed Authorization: Zero-touch OAuth for MCP | Model Context Protocol Blog"
[10]: https://dora.dev/research/2025/dora-report/?utm_source=chatgpt.com "DORA | State of AI-assisted Software Development 2025"
[11]: https://dora.dev/ai/gen-ai-report/report/?utm_source=chatgpt.com "DORA | Download the Impact of Generative AI in Software Development"
[12]: https://about.gitlab.com/press/releases/2026-05-21-gitlab-19-extends-intelligent-orchestration-to-close-the-gap-between-writing-code-and-shipping-it/?utm_source=chatgpt.com "GitLab 19.0 Extends Intelligent Orchestration to Close the Gap Between Writing Code and Shipping It"
