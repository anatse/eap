# Agent-native specification development

## Purpose

Дать агенту работать по спецификации системы как по маршруту: находить
требования и изменения по смыслу, видеть принятые задачи своего репозитория и
оставлять следы, по которым каждый артефакт возводится к требованию, которое
его породило.

## Requirements

### Requirement: An agent can inspect adopted change tasks by repository
<!-- id: REQ-AGENT-SDD-001 -->
The platform MUST expose the adopted tasks of a System-level change together
with the implementation repository and lifecycle status that own each task.

#### Scenario: The coordinator sees only traceable queue items
- **WHEN** an authorized coordinator reads an adopted change
- **THEN** each visible repository contains only tasks linked to that change's
  `repository_change` row
- **AND** every returned task retains its source `spec_change_task` link

### Requirement: Repository ACLs apply to task aggregation
<!-- id: REQ-AGENT-SDD-002 -->
The platform MUST omit task groups for implementation repositories the caller
cannot read, even when the caller can read the System-level change itself.

#### Scenario: A coordinator cannot use aggregation to bypass repository ACLs
- **WHEN** the caller lacks read access to one scoped implementation repository
- **THEN** that repository's tasks are absent from the aggregated result

### Requirement: Agent-produced artifacts retain specification origin
<!-- id: REQ-AGENT-SDD-003 -->
The platform MUST be able to explain which scoped repository change and
adopted agent task produced an agent-created commit or Merge Request.

#### Scenario: A coordinator follows a change to an agent artifact
- **WHEN** an authorized coordinator reads a traceable System change
- **THEN** the response contains the requirement delta, repository change,
  adopted task, agent action and resulting commit or Merge Request references
- **AND** repositories the caller cannot read are absent from the response

### Requirement: An agent can find current files by meaning
<!-- id: REQ-AGENT-SDD-004 -->
The platform MUST expose semantic retrieval over the current text files of a
repository while retaining the exact indexed blob identity and embedding model.

#### Scenario: Semantic file search returns an inspectable source
- **WHEN** an authorized agent searches for a natural-language description of
  behavior in a repository
- **THEN** the result contains the file path, indexed blob oid and vector distance
- **AND** the agent can fetch the same blob version using the returned identity

#### Scenario: Semantic file search respects repository ACLs
- **WHEN** an agent lacks read access to a repository
- **THEN** the semantic file search is rejected before vector retrieval

### Requirement: An agent can find Merge Requests by meaning
<!-- id: REQ-AGENT-SDD-005 -->
The platform MUST expose semantic retrieval over a repository's Merge Request
title and description while retaining the embedding model and the source
branch revision captured for each result.

#### Scenario: Semantic MR search returns review context
- **WHEN** an authorized agent searches for a natural-language description of
  a change or review context
- **THEN** the result contains the Merge Request id, title, description and
  vector distance
- **AND** it contains the indexed source branch SHA when that branch revision
  was available

#### Scenario: Semantic MR search respects repository ACLs
- **WHEN** an agent lacks read access to the target repository
- **THEN** the semantic Merge Request search is rejected before vector
  retrieval

### Requirement: An agent can find OpenSpec requirements by meaning
<!-- id: REQ-AGENT-SDD-006 -->
The platform MUST expose semantic retrieval over the current projected
OpenSpec requirements while retaining the stable requirement key and the
source revision from which the requirement was indexed.

#### Scenario: Semantic requirement search returns traceable context
- **WHEN** an authorized agent searches for a natural-language description of
  required behavior
- **THEN** the result contains the capability key, stable requirement key,
  requirement text and vector distance
- **AND** it contains the source SHA of the current OpenSpec projection
<!-- verify: context=ci/spec-requirement-search; command=cargo test --locked -p server -->

#### Scenario: Semantic requirement search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing the
  OpenSpec projection
- **THEN** the semantic requirement search is rejected before vector
  retrieval

### Requirement: An agent can find architecture elements by meaning
<!-- id: REQ-AGENT-SDD-007 -->
The platform MUST expose semantic retrieval over the current projected
architecture model while retaining the author-controlled stable element ID,
element kind and source revision from which the element was indexed.

#### Scenario: Semantic architecture search returns a traceable boundary
- **WHEN** an authorized agent searches for a natural-language description of
  an architectural boundary or component
- **THEN** the result contains the element name, kind and vector distance
- **AND** it contains the stable element ID and source SHA of the current
  architecture projection

#### Scenario: Semantic architecture search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing the
  architecture model
- **THEN** the semantic architecture search is rejected before vector
  retrieval

### Requirement: An agent can find decision rationale by meaning
<!-- id: REQ-AGENT-SDD-008 -->
The platform MUST expose semantic retrieval over ADR-like decision records
while retaining their author kind and links to the commit or Merge Request
that motivated the decision.

#### Scenario: Semantic decision search returns rationale links
- **WHEN** an authorized agent searches for a natural-language description of
  a design trade-off or rationale
- **THEN** the result contains the decision title, body and vector distance
- **AND** it contains the source commit or Merge Request link when present
- **AND** it retains whether the decision was recorded by a human or an agent

#### Scenario: Semantic decision search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing a decision
- **THEN** the semantic decision search is rejected before vector retrieval

### Requirement: An agent can compare workspace baselines
<!-- id: REQ-AGENT-SDD-024 -->
The coordinator MUST be able to compare each readable implementation
repository's current default-branch tip with the immutable snapshot recorded
for a System-level change.

#### Scenario: The workspace reports divergence
- **WHEN** an authorized agent calls `get_workspace_status`
- **THEN** each readable scoped repository includes its lifecycle status,
  baseline SHA and current SHA
- **AND** `diverged` is true when the current tip differs from the snapshot

### Requirement: An agent can create a coordinated workspace
<!-- id: REQ-AGENT-SDD-025 -->
The platform MUST provide a durable workspace identity for a System-level
change and create one branch from the immutable snapshot baseline for each
implementation repository in scope.

#### Scenario: Repeating creation is idempotent
- **WHEN** an authorized agent requests a workspace with the same System,
  change and workspace key more than once
- **THEN** the platform returns the same workspace identity and branch names
- **AND** it does not create a second branch set

#### Scenario: Partial branch creation remains visible
- **WHEN** branch creation succeeds in one repository but fails in another
- **THEN** the workspace result records each repository independently
- **AND** the overall status is `PARTIAL` rather than falsely reporting ready

### Requirement: An agent can receive routed workspace context
<!-- id: REQ-AGENT-SDD-026 -->
The platform MUST expose the changed files and linked agent tasks for each
readable repository in a coordinated workspace.

#### Scenario: Context follows the workspace baseline
- **WHEN** an agent changes a file on one coordinated workspace branch
- **THEN** the workspace context returns that file relative to the immutable
  snapshot baseline
- **AND** it returns tasks linked to that repository's `repository_change`

#### Scenario: Repository access remains bounded
- **WHEN** the caller can read the System but cannot read one implementation
  repository
- **THEN** that repository is omitted from workspace context
- **AND** no task or file from it is returned

### Requirement: Agent work is represented by a first-class run
<!-- id: REQ-AGENT-SDD-009 -->
The platform MUST represent an external agent execution as a durable Agent Run
linked to its System, OpenSpec change, task, actor, harness, model, Context
Pack, grant, actions, Git artifacts, checks, human decisions, usage, and
outcome.

#### Scenario: One timeline explains an agent execution
- **WHEN** an agent run has proposed changes, received feedback, and finished
- **THEN** REST, MCP, and UI expose one ordered timeline of those facts
- **AND** every server-observed artifact links back to the run
- **AND** caller-reported model usage is marked as caller-reported

#### Scenario: Lifecycle transitions are explicit
- **WHEN** a run is created, started, waiting for feedback or a human, resumed,
  completed, failed, cancelled, or timed out
- **THEN** the platform records a valid state transition and its timestamp
- **AND** terminal states cannot be silently reopened or rewritten

### Requirement: An Agent Run has bounded and revocable authority
<!-- id: REQ-AGENT-SDD-010 -->
The platform MUST derive a short-lived run grant from the approved change and
task scope, including allowed repositories, paths, MCP tools, and expiration. An
Agent Run MAY be opened by an agent actor as well as by a human; where risk
policy requires human approval, the run MUST NOT begin work until that approval
is recorded.

#### Scenario: A run receives only task-scoped authority
- **WHEN** an authorized actor opens a run for one repository task
- **THEN** its grant contains no repository, path, or tool outside the task and
  applicable risk policy
- **AND** every use of that grant is attributed to the run

#### Scenario: An agent opens its own run
- **WHEN** an agent actor opens a run against a task adopted in a repository it may write
- **THEN** the run is created without a human creating it first
- **AND** its grant is still bounded to that task's scope

#### Scenario: Risk approval gates the start of work
- **WHEN** a run's risk policy requires human approval and none is recorded yet
- **THEN** the run cannot yet authorize a repository write
- **AND** the pending approval is visible on the run timeline

#### Scenario: Out-of-scope access is denied without disclosure
- **WHEN** the run attempts a forbidden repository, path, or MCP operation
- **THEN** the operation is denied before protected content is returned
- **AND** the denial and policy reason are attached to the run timeline

#### Scenario: Terminal runs lose authority
- **WHEN** a run completes, fails, is cancelled, times out, or is revoked
- **THEN** its grant can no longer authenticate a new operation
- **AND** grant revocation is recorded as a server-confirmed fact

### Requirement: Agent context is reproducible and access-filtered
<!-- id: REQ-AGENT-SDD-011 -->
The platform MUST provide an immutable Context Pack manifest that identifies
the context supplied to a run and pins each authoritative Git-backed entry to a
repository identity and source SHA.

#### Scenario: Context can be reproduced
- **WHEN** an auditor opens a completed run
- **THEN** the run exposes the Context Pack identity and manifest hash
- **AND** every included requirement, snapshot, task, decision, policy, and Git
  source has stable identity and provenance

#### Scenario: Retrieval evidence is not presented as authority
- **WHEN** semantic or code search contributes an item to the Context Pack
- **THEN** the item is labelled as a retrieval result with query and source
- **AND** it is distinguishable from an authoritative requirement or policy

#### Scenario: Context respects repository authorization
- **WHEN** the run cannot read a participating repository or path
- **THEN** no content or metadata from that scope appears in the Context Pack
- **AND** the manifest does not reveal hidden object names

### Requirement: An agent can safely iterate on its workspace branch
<!-- id: REQ-AGENT-SDD-012 -->
The platform MUST provide an MCP operation for committing subsequent multi-file
changes only to the calling run's registered workspace branch.

#### Scenario: A correction advances an owned branch atomically
- **WHEN** the run submits allowed file operations and the current
  `expected_old_sha`
- **THEN** the platform creates a commit and advances only the registered
  workspace ref with compare-and-swap semantics
- **AND** the commit links to the run, task, requirement, and repository change

#### Scenario: A stale or foreign update cannot overwrite work
- **WHEN** `expected_old_sha` is stale, the branch is not owned by the run, or
  any changed path is outside the grant
- **THEN** no commit or ref update is published
- **AND** the conflict or denial is preserved in the run timeline

#### Scenario: Protected branches remain unavailable
- **WHEN** the operation targets a default or protected branch directly
- **THEN** the platform denies the operation regardless of agent-provided input

### Requirement: Review and verification feedback closes the agent loop
<!-- id: REQ-AGENT-SDD-013 -->
The platform MUST expose aggregated merge-request, review, comment, check, and
Merge Gate feedback and route new feedback to the run that produced the
affected artifact.

#### Scenario: A failed check can be corrected by the same run
- **WHEN** a required check fails for an agent commit
- **THEN** the run can read the failing context, annotations, and current Merge
  Gate blockers
- **AND** a permitted correction creates a later commit in the same workspace
- **AND** the recheck result remains linked to the original run

#### Scenario: Feedback delivery is idempotent and policy-controlled
- **WHEN** the same feedback event is delivered more than once
- **THEN** it does not create duplicate run events or duplicate executions
- **AND** automatic run resumption occurs only when policy permits it

### Requirement: Risk decisions are deterministic and explainable
<!-- id: REQ-AGENT-SDD-014 -->
The platform MUST compute a minimum LOW, MEDIUM, or HIGH risk class from
server-observed change facts and apply a versioned policy to authority,
sandboxing, budgets, checks, and human gates.

#### Scenario: Platform facts determine the minimum risk
- **WHEN** a change touches sensitive paths, security or infrastructure,
  public APIs, shared dependencies, deletions, binaries, or protected branches
- **THEN** the policy evaluates those facts deterministically
- **AND** an LLM recommendation cannot lower the computed risk class

#### Scenario: A policy decision remains auditable
- **WHEN** policy allows, denies, or requires a human decision
- **THEN** the run records the policy version, evaluated facts, result, and
  reason
- **AND** policy loaded from an untrusted source branch cannot weaken the
  target-branch policy

#### Scenario: A high-risk action requires a human decision and can resume
- **WHEN** an Agent Run attempts an action whose server-observed facts raise
  the minimum risk to HIGH
- **THEN** the platform persists an `escalate` or `human_gate` evaluation and
  moves a running Agent Run to `waiting_human`
- **AND** the scoped agent grant cannot approve its own evaluation
- **WHEN** an authorized human approves that exact evaluation
- **THEN** the approval records the approver, reason, policy action, and facts
  hash
- **AND** after the Agent Run resumes, only a retry with the same action and
  facts hash is allowed to proceed

### Requirement: Requirement scenarios have executable evidence
<!-- id: REQ-AGENT-SDD-015 -->
The platform MUST link every pilot-critical OpenSpec requirement scenario to a
concrete check context or test command and expose its result to Merge Gate.

#### Scenario: Passing evidence is pinned to the reviewed revision
- **WHEN** a linked check passes for the merge-request head SHA
- **THEN** the requirement scenario displays the check identity, SHA, result,
  and evidence reference

#### Scenario: Missing or stale evidence blocks acceptance
- **WHEN** a required scenario has no result, a failed result, or a result for
  an older revision
- **THEN** Merge Gate reports the scenario as an explicit blocker
- **AND** an agent review cannot satisfy a human-only acceptance gate

### Requirement: A real external agent can execute the pilot contract
<!-- id: REQ-AGENT-SDD-016 -->
The platform MUST support at least one external agent harness that can create a
run, consume its Context Pack and grant, work through MCP, receive feedback,
and finish with an attributed outcome.

#### Scenario: The solution is produced by an external agent
- **WHEN** the pilot starts with an unfamiliar OpenSpec change
- **THEN** two separately scoped external agent runs plan or implement work in
  the three-repository fixture
- **AND** the executable demo does not contain the final code solution as a
  pre-authored payload

#### Scenario: Parallel work remains independently reviewable
- **WHEN** the two runs work on related tasks concurrently
- **THEN** their workspace commits, grants, and merge requests remain distinct
- **AND** stack dependencies and human decision points remain visible

### Requirement: The pilot produces comparable decision evidence
<!-- id: REQ-AGENT-SDD-017 -->
The platform MUST generate a Pilot Scorecard and machine-readable export for
the platform run and a control run of the same task on a standard Git service.

#### Scenario: Security and traceability are measured without estimates
- **WHEN** the pilot finishes
- **THEN** the scorecard reports trace completeness, denied operations, grant
  expiry, check enforcement, human gates, and final outcome from recorded facts

#### Scenario: Efficiency is reported without unsupported uplift claims
- **WHEN** platform and control evidence is available
- **THEN** the scorecard compares elapsed time, active human effort,
  clarifications, CI/review iterations, first-pass success, usage, and cost when
  the runtime reports it
- **AND** unavailable metrics are labelled unavailable rather than estimated

### Requirement: Агент может открыть набор merge request'ов координированного рабочего пространства
<!-- id: REQ-AGENT-SDD-018 -->
Платформа MUST открывать по одному merge request на каждый
репозиторий-реализацию координированного рабочего пространства, привязывать
каждый merge request к собственной записи `repository_change` этого
репозитория и сообщать итог по каждому репозиторию отдельно, а не одним
общим успехом.

#### Scenario: По одному запросу на репозиторий, каждый привязан к своему изменению
- **WHEN** авторизованный агент открывает набор merge request'ов для рабочего
  пространства, ветки которого созданы в трёх репозиториях-реализациях
- **THEN** платформа открывает по одному merge request в каждом из трёх репозиториев
- **AND** каждый merge request доступен из собственной записи `repository_change`

#### Scenario: Повторный вызов идемпотентен
- **WHEN** агент открывает набор merge request'ов для того же рабочего пространства повторно
- **THEN** платформа возвращает уже существующие merge request'ы
- **AND** не открывает второй merge request ни в одном репозитории

#### Scenario: Частичное открытие остаётся видимым
- **WHEN** открытие удалось в одном репозитории и не удалось в другом
- **THEN** набор фиксирует каждый репозиторий отдельно с его собственной ошибкой
- **AND** статус набора — `PARTIAL`, а не ложное сообщение об успехе

### Requirement: Готовность набора вычисляется из реального состояния merge request'ов
<!-- id: REQ-AGENT-SDD-019 -->
Платформа MUST вычислять готовность набора изменений из текущего состояния
его merge request'ов по репозиториям и MUST NOT сообщать набор готовым, пока
хотя бы один входящий в него репозиторий не слит или заблокирован.

#### Scenario: Один неслитый репозиторий блокирует набор
- **WHEN** два репозитория из трёх слиты, а в третьем merge request ещё открыт
- **THEN** набор сообщает, что он не готов
- **AND** называет репозиторий, который остаётся незакрытым

#### Scenario: Заблокированная проверка сообщается по своему репозиторию
- **WHEN** обязательная проверка не прошла в одном репозитории набора
- **THEN** набор сообщает этот репозиторий как заблокированный с контекстом упавшей проверки
- **AND** состояния остальных репозиториев не меняются

#### Scenario: Готовность — это факт, а не утверждение
- **WHEN** merge request из набора слит в обход операции набора
- **THEN** готовность набора отражает это слияние при следующем чтении
- **AND** ни один сохранённый статус не имеет приоритета над самими merge request'ами

### Requirement: Merge request может быть открыт поверх другого
<!-- id: REQ-AGENT-SDD-023 -->
Платформа MUST позволять открыть merge request поверх другого открытого merge
request того же репозитория, выводя целевую ветку нового запроса из исходной
ветки базового, и MUST игнорировать целевую ветку, присланную клиентом, чтобы
сохранённая связь и фактическая база в Git не могли разойтись. При слиянии
базового запроса платформа MUST перенацелить каждый открытый запрос, стоящий
непосредственно поверх него, на собственную цель базового — один шаг на одно
слияние.

#### Scenario: Целевая ветка выводится из базового запроса
- **WHEN** агент открывает merge request поверх открытого базового запроса
- **THEN** целевой веткой нового запроса становится исходная ветка базового
- **AND** целевая ветка, присланная клиентом, игнорируется

#### Scenario: Поверх закрытого или слитого запроса встать нельзя
- **WHEN** агент пытается открыть запрос поверх запроса, который не открыт
- **THEN** платформа отклоняет создание
- **AND** называет статус базового запроса

#### Scenario: Стек телескопически сходится на ствол
- **WHEN** базовый запрос слит
- **THEN** каждый открытый запрос поверх него нацелен на собственную цель базового
- **AND** перенацеливание выполняется на один шаг, без рекурсии по всему стеку

#### Scenario: Брошенная база видна, а не исправлена молча
- **WHEN** базовый запрос закрыт без слияния
- **THEN** зависимый запрос не перенацеливается
- **AND** у него виден реальный статус базового запроса

#### Scenario: Уже закрытые зависимые запросы не трогаются
- **WHEN** зависимый запрос был закрыт до слияния базы
- **THEN** платформа оставляет его без изменений

### Requirement: Зависимый набор перенацеливается при слиянии базового
<!-- id: REQ-AGENT-SDD-020 -->
Это правило распространяет REQ-AGENT-SDD-023 со стека внутри одного
репозитория на набор, охватывающий несколько репозиториев. При слиянии
базового набора изменений платформа MUST перенацелить каждый
открытый зависимый merge request на ветку, в которую влилась его собственная
база, по одному шагу в каждом репозитории, и MUST сообщить о репозитории,
где база не влилась, вместо того чтобы перенацеливать его.

#### Scenario: Оба зависимых репозитория телескопически переходят на ствол
- **WHEN** базовый набор, охватывающий два репозитория, слит
- **AND** у зависимого набора в каждом из них открыт merge request поверх базового
- **THEN** каждый зависимый merge request нацелен на ветку, в которую влилась его база
- **AND** ни один зависимый merge request не слит как побочный эффект

#### Scenario: Репозиторий, где база не влилась, сообщается
- **WHEN** база слита в одном репозитории и закрыта без слияния в другом
- **THEN** зависимый merge request в слитом репозитории перенацелен
- **AND** про другой репозиторий сообщается, что корректной новой цели нет

#### Scenario: Затрагиваются только открытые зависимые запросы
- **WHEN** зависимый merge request был закрыт до слияния его базы
- **THEN** платформа оставляет этот merge request без изменений

### Requirement: Репозиторий-реализация разрешает спецификацию своей системы
<!-- id: REQ-AGENT-SDD-021 -->
Агент, работающий в репозитории-реализации, MUST иметь возможность
получить требования своей системы, не зная, в каком репозитории они хранятся,
а контекст рабочего пространства MUST нести требования, к которым привязана
работа.

#### Scenario: Чтение capability из репозитория-реализации разрешается в SPEC-репозиторий системы
- **WHEN** авторизованный агент запрашивает список capability для репозитория,
  входящего в систему не в роли `SPEC`
- **THEN** платформа отвечает из проекции SPEC-репозитория этой системы
- **AND** агенту не требуется указывать идентификатор репозитория спецификации
<!-- acceptance: required -->
<!-- verify: context=ci/spec-projection-resolution; command=cargo test --locked -p server tests::spec_resolution_tests:: -- --nocapture -->

#### Scenario: Контекст рабочего пространства несёт реализуемые требования
- **WHEN** агент читает контекст координированного рабочего пространства
- **THEN** контекст набора содержит требования изменения по стабильному
  идентификатору, один раз на весь набор, а не по одному разу на репозиторий
- **AND** требование, имеющее только временный ключ, помечено как временное
- **AND** по каждому репозиторию контекст содержит его собственные принятые задачи

#### Scenario: Репозиторий вне какой-либо системы работает по-прежнему
- **WHEN** агент запрашивает список capability для репозитория, не входящего ни в одну систему
- **THEN** платформа отвечает только из проекции самого этого репозитория
- **AND** не придумывает ответ системного уровня

### Requirement: Набор изменений можно слить одной координированной операцией
<!-- id: REQ-AGENT-SDD-022 -->
Платформа MUST сливать merge request'ы набора одной операцией, которая идёт
репозиторий за репозиторием и останавливается на первом репозитории, который
слить не удалось, сообщая, что было слито, а что нет. Платформа MUST NOT
утверждать, что набор сливается атомарно: каждый репозиторий — независимое
слияние Git, и частично слитый набор MUST сообщаться как таковой и MUST
допускать продолжение.

#### Scenario: Неготовый набор отклоняется до любого слияния
- **WHEN** авторизованный вызывающий сливает набор, в котором один репозиторий заблокирован
- **THEN** платформа отклоняет операцию и называет блокирующий репозиторий
- **AND** ни один репозиторий набора не слит

#### Scenario: Операция останавливается на первом неудавшемся репозитории
- **WHEN** слияние удалось в первом репозитории и не удалось во втором
- **THEN** платформа останавливается и не пытается слить оставшиеся репозитории
- **AND** сообщает первый репозиторий слитым, а второй — с его ошибкой

#### Scenario: Частично слитый набор продолжается, а не начинается заново
- **WHEN** тот же набор сливают повторно после частичного отказа
- **THEN** платформа пропускает уже слитые репозитории
- **AND** продолжает с того репозитория, который не удался

#### Scenario: Частично слитый набор никогда не считается завершённым
- **WHEN** набор слит в двух репозиториях из трёх
- **THEN** набор сообщает себя частично слитым и называет незакрытый репозиторий
- **AND** не сообщается как `MERGED`

### Requirement: OpenSpec execution status reflects durable facts
<!-- id: REQ-AGENT-SDD-027 -->
The platform MUST preserve source checklist completion when it creates adopted
agent tasks and MUST reconcile each scoped repository change from durable task,
artifact, verification, and Merge Request facts.

#### Scenario: Completed source tasks are not reopened
- **WHEN** an OpenSpec change is adopted after one or more source tasks are already marked done
- **THEN** the corresponding adopted tasks are terminal and do not return to the open queue
- **AND** re-adoption does not reopen or duplicate them

#### Scenario: A partial implementation remains visibly incomplete
- **WHEN** some adopted tasks, artifacts, checks, or Merge Requests are still incomplete or failing
- **THEN** the repository change is not reported as completed, verified, or merged
- **AND** the response names the remaining blockers

#### Scenario: A fully verified implementation reaches a terminal state
- **WHEN** all adopted tasks are done, an implementation artifact exists, required verification succeeds, and every scoped Merge Request is merged
- **THEN** the repository change advances through the valid lifecycle edges to `MERGED`
- **AND** the transition and its evidence remain visible in REST, MCP, and the specification history

### Requirement: Агент получает рабочее соглашение одним обращением
<!-- id: REQ-AGENT-SDD-028 -->
Платформа MUST отдавать агенту по одному обращению всё, что ему нужно знать,
чтобы правильно работать **в том контексте, где он работает**: действующие для
этого контекста правила, его проектный контекст и порядок работы с
инструментами. Ответ MUST быть достаточным для начала работы без чтения файлов
репозитория, поскольку агент, работающий через инструментальный интерфейс,
файлов не видит. Платформа MUST NOT отдавать одно и то же соглашение независимо
от контекста: у разных организаций, репозиториев и задач они разные.

#### Scenario: Одно обращение достаточно для начала работы
- **WHEN** агент, ничего не знающий о проекте, запрашивает рабочее соглашение своего контекста
- **THEN** он получает действующие для этого контекста правила, проектный контекст и порядок работы
- **AND** ему не требуется читать файлы репозитория, чтобы начать

#### Scenario: Разные репозитории получают разные соглашения
- **WHEN** агент запрашивает соглашение в одном репозитории, а затем в другом, где объявлены иные правила
- **THEN** он получает разные соглашения
- **AND** ни одно из них не является общим для платформы умолчанием

#### Scenario: Отдаётся действующая редакция
- **WHEN** нормативные правила изменились
- **THEN** следующее обращение возвращает изменённую редакцию
- **AND** прежняя не продолжает отдаваться

### Requirement: Вход обнаружим агентом, который о нём не знает
<!-- id: REQ-AGENT-SDD-029 -->
Платформа MUST делать это обращение обнаружимым для агента, не осведомлённого о
его существовании: указание на него MUST присутствовать там, где агент видит
описание доступных ему действий, до первого вызова. Знание о рабочем
соглашении MUST NOT предполагаться заранее.

#### Scenario: Агент узнаёт о соглашении до первого действия
- **WHEN** агент получает перечень доступных ему действий
- **THEN** среди описаний присутствует указание на рабочее соглашение
- **AND** это указание видно до выполнения любого действия

#### Scenario: Отсутствие предварительного знания не мешает
- **WHEN** агент подключается впервые и не имеет сведений о проекте
- **THEN** он способен найти рабочее соглашение из одного лишь перечня действий

### Requirement: Правила отдаются по типу создаваемого артефакта
<!-- id: REQ-AGENT-SDD-030 -->
Когда агент называет тип артефакта, который собирается создать, платформа MUST
возвращать правила, относящиеся именно к нему, вместе с общим контекстом, и
MUST NOT возвращать правила, к этому артефакту не относящиеся. Обращение без
указания типа MUST возвращать общий контекст и перечень типов, для которых
правила заданы.

#### Scenario: Правила сужаются до названного артефакта
- **WHEN** агент запрашивает рабочее соглашение, называя тип артефакта
- **THEN** ответ содержит правила этого типа и общий контекст
- **AND** не содержит правил других типов

#### Scenario: Без указания типа виден перечень
- **WHEN** агент запрашивает рабочее соглашение, не называя тип артефакта
- **THEN** ответ содержит общий контекст
- **AND** называет типы артефактов, для которых заданы правила

### Requirement: Отдаваемое соглашение происходит из принятой правды, а не из копии
<!-- id: REQ-AGENT-SDD-031 -->
Содержимое рабочего соглашения MUST происходить из того, что объявлено для
самого контекста — его принятых требований и его проектной конфигурации.
Платформа MUST NOT хранить собственную редакцию правил и MUST NOT считать
правила какого-либо одного репозитория встроенными в неё. Если для контекста
ничего не объявлено ни на одном уровне, ответ MUST называть это явно и MUST NOT
подменяться умолчанием, выглядящим как действующее соглашение.

#### Scenario: Изменение источника видно в ответе
- **WHEN** требование нормативных правил изменено в принятой спецификации
- **THEN** рабочее соглашение отражает изменение
- **AND** нигде не сохраняется прежняя формулировка

#### Scenario: Недоступный источник назван, а не подменён
- **WHEN** для контекста не объявлено правил ни на одном уровне
- **THEN** ответ явно сообщает, что соглашения нет
- **AND** не возвращает умолчание, неотличимое от действующего соглашения

#### Scenario: Правила одного репозитория не встроены в платформу
- **WHEN** агент работает в репозитории, который своих правил не объявлял, и его организация тоже
- **THEN** ответ не содержит правил, объявленных каким-либо другим репозиторием

### Requirement: Рабочее соглашение видно человеку там, где он подключает агента
<!-- id: REQ-AGENT-SDD-032 -->
Страница настройки подключения по MCP MUST показывать действующее рабочее
соглашение отдельным разделом — рядом с тем, как подключить клиента, поскольку
именно там человек решает, кого и на каких условиях он подключает. Показываемое
MUST происходить из того же источника, что и ответ инструмента, и MUST NOT быть
отдельной копией в интерфейсе.

#### Scenario: Правила видны на странице подключения
- **WHEN** человек открывает страницу настройки подключения по MCP
- **THEN** он видит раздел с действующими правилами работы
- **AND** видит его вместе с указаниями по подключению клиента, а не отдельной страницей

#### Scenario: Интерфейс не расходится с тем, что получает агент
- **WHEN** нормативные правила изменены
- **THEN** страница показывает изменённую редакцию
- **AND** показанное совпадает с тем, что возвращается агенту

#### Scenario: Недоступность источника видна и человеку
- **WHEN** источник правил недоступен или пуст
- **THEN** страница сообщает об этом явно
- **AND** не показывает пустой раздел, выглядящий как отсутствие правил

### Requirement: Соглашение разрешается по уровням, от частного к общему
<!-- id: REQ-AGENT-SDD-033 -->
Рабочее соглашение MUST разрешаться из объявленного на нескольких уровнях —
репозиторий, его организация, развёртывание, — где более частный уровень
переопределяет более общий, правило за правилом, а не целиком. Репозиторий,
объявивший одно правило, MUST сохранять остальные унаследованными. Ответ MUST
называть, с какого уровня пришло каждое правило, чтобы читающий отличал
собственное от унаследованного.

#### Scenario: Частное правило переопределяет общее, остальные наследуются
- **WHEN** организация объявила несколько правил, а репозиторий переопределил одно из них
- **THEN** ответ содержит переопределённое правило в редакции репозитория
- **AND** содержит остальные правила организации без изменений

#### Scenario: Происхождение каждого правила названо
- **WHEN** агент получает разрешённое соглашение
- **THEN** по каждому правилу видно, на каком уровне оно объявлено
- **AND** собственное правило репозитория отличимо от унаследованного

#### Scenario: Отсутствие своего уровня не обнуляет соглашение
- **WHEN** репозиторий не объявлял собственных правил, а его организация объявила
- **THEN** агент получает правила организации
- **AND** ответ называет их унаследованными

### Requirement: Соглашение объявляется и в репозитории, и в платформе, и объявленное в репозитории имеет приоритет
<!-- id: REQ-AGENT-SDD-034 -->
Платформа MUST принимать объявление соглашения двумя способами: как часть
самого репозитория и как настройку в платформе, — чтобы репозиторий, не
принявший спецификационный формат, всё равно мог иметь правила. Когда для
одного и того же уровня объявлены оба, объявленное **в репозитории** MUST иметь
приоритет. Ответ MUST показывать, каким из двух способов объявлено каждое
действующее правило, и MUST NOT молча выбирать одно из двух, скрывая
существование другого.

#### Scenario: Репозиторий без спецификационного формата всё равно имеет правила
- **WHEN** репозиторий не объявляет собственного соглашения, но оно настроено для него в платформе
- **THEN** агент получает эти правила
- **AND** ответ называет их настроенными в платформе, а не собственными правилами репозитория

#### Scenario: Объявленное в репозитории побеждает настроенное в платформе
- **WHEN** для одного правила есть и объявление в репозитории, и настройка в платформе
- **THEN** действует объявленное в репозитории
- **AND** ответ показывает, что оно перекрывает настроенное

#### Scenario: Существование второго объявления не скрывается
- **WHEN** для уровня присутствуют оба способа объявления
- **THEN** ответ показывает оба и то, какое из них действует
- **AND** не выглядит так, будто объявление было одно

### Requirement: Агентская запись в репозиторий выполняется под Agent Run, привязанным к принятой задаче
<!-- id: REQ-AGENT-SDD-035 -->
Когда запись в репозиторий — предложение изменения файла, коммит рабочего
пространства, открытие merge request — выполняется токеном агента
(`TokenKind::Agent`), платформа MUST требовать, чтобы вызов был отнесён к
действующему нетерминальному Agent Run, чья задача адоптирована в этом
репозитории, и MUST отклонять такой вызов без следа. Требование действует как
настройка уровня репозитория: значение по умолчанию — требовать; репозиторий
MAY явно отключить его, и более частный уровень переопределяет более общий (тот
же порядок разрешения, что у REQ-AGENT-SDD-033/034). Когда не объявлено ни на
одном уровне, требование действует. Та же запись человеческим токеном MUST NOT
быть затронута ни при каком значении настройки.

#### Scenario: Агентская запись без Agent Run отклоняется
- **WHEN** токен агента предлагает изменение файла или открывает merge request, не называя Agent Run, в репозитории, где настройка не отключена
- **THEN** платформа отклоняет вызов
- **AND** сообщение называет отсутствующий след, а не общую ошибку

#### Scenario: Запись под завершённым run отклоняется
- **WHEN** токен агента пишет, называя Agent Run в терминальном состоянии
- **THEN** платформа отклоняет вызов
- **AND** называет причиной терминальное состояние run

#### Scenario: Запись под run, чья задача не адоптирована здесь, отклоняется
- **WHEN** токен агента пишет под Agent Run, задача которого не адоптирована в этом репозитории
- **THEN** платформа отклоняет вызов
- **AND** не создаёт ни коммита, ни ветки, ни merge request

#### Scenario: Репозиторий без объявленной настройки под запретом
- **WHEN** ни репозиторий, ни его организация не объявляли эту настройку
- **THEN** агентская запись без следа отклоняется
- **AND** значение по умолчанию — требовать, а не разрешать

#### Scenario: Репозиторий явно отключил требование
- **WHEN** репозиторий объявил настройку отключённой и токен агента пишет без Agent Run
- **THEN** запись проходит
- **AND** это отключение видно тому, кто читает настройку репозитория

#### Scenario: Человеческий токен пишет без Agent Run
- **WHEN** человеческий токен делает ту же самую запись без Agent Run
- **THEN** запись проходит
- **AND** правило про агентский след её не касается

### Requirement: Ad-hoc агентская работа привязывается к постоянному «operations», а не требует отдельного change
<!-- id: REQ-AGENT-SDD-036 -->
Платформа MUST NOT требовать отдельного OpenSpec change для агентской работы,
которая не меняет контракт поведения — правок инфраструктуры, тестов, оснастки,
рефакторинга. Платформа MUST предоставлять на репозиторий постоянную сущность
изменения вида «operations», не порождённую спецификацией и освобождённую от
правила архивации, к которой такая работа привязывается. Эта сущность MUST
заводиться явным обращением — предпочтительно агентом, — а не появляться
автоматически. Каждый пункт ad-hoc работы MUST быть отдельной задачей под
«operations», чтобы запуски различались в таймлайне. След
(`agent_run_id` + `repository_change_id` + `agent_task_id`) остаётся непустым и
для ad-hoc работы.

#### Scenario: Инфраструктурная правка привязана к следу без нового change
- **WHEN** агент заводит «operations», создаёт под ним задачу на этот пункт, открывает Agent Run и merge request
- **THEN** merge request несёт полный след через задачу «operations»
- **AND** для этого не заведён новый каталог `openspec/changes/`

#### Scenario: «operations» заводится явным действием, а не само
- **WHEN** агент впервые делает ad-hoc правку в репозитории без «operations»
- **THEN** он заводит «operations» отдельным обращением
- **AND** платформа не создаёт его молча на первой записи

#### Scenario: Каждый пункт работы — своя задача
- **WHEN** агент делает две несвязанные ad-hoc правки
- **THEN** каждая идёт под своей задачей и своим Agent Run
- **AND** таймлайн различает их, а не сливает в одну

#### Scenario: «operations» не выглядит как обычный change
- **WHEN** кто-либо перечисляет изменения спецификации репозитория
- **THEN** «operations» не появляется среди них как обычный change
- **AND** не сообщается завершённым или подлежащим архивации

### Requirement: Порядок работы, доводящий агента до следа, доставляется на старте
<!-- id: REQ-AGENT-SDD-037 -->
Рабочее соглашение, отдаваемое платформой (REQ-AGENT-SDD-028), и указатель на
него в `InitializeResult.instructions` (REQ-AGENT-SDD-029) MUST описывать полную
петлю, которую агент проходит, чтобы внести изменение: адоптировать change (или
взять постоянную задачу), открыть Agent Run под задачу, claim'ить задачу,
открыть merge request, несущий след run и задачи, завершить задачу. Агент,
подключившийся впервые и не знающий о проекте, MUST быть способен произвести
merge request со следом из одного лишь интерфейса инструментов, без человека,
который его перенаправляет.

#### Scenario: Порядок называет всю петлю
- **WHEN** агент получает рабочее соглашение своего контекста
- **THEN** порядок работы называет adopt, Agent Run, claim, merge request со следом и завершение задачи в их последовательности

#### Scenario: Агент доходит до следа без подсказки человека
- **WHEN** агент, ничего не знающий о проекте, следует полученному порядку
- **THEN** он открывает merge request, несущий след run и задачи
- **AND** этот merge request виден в трассировке изменения

#### Scenario: Указание на отклонение видно до первого действия
- **WHEN** агент получает `instructions` на `initialize`
- **THEN** среди них сказано, что агентская запись без Agent Run и адоптированной задачи отклоняется
- **AND** это сказано до выполнения любого действия

### Requirement: Отклонение агентской записи без следа объяснимо и восстановимо
<!-- id: REQ-AGENT-SDD-038 -->
Когда платформа отклоняет агентскую запись за отсутствие следа, ответ MUST
содержать достаточно, чтобы агент сам дошёл до допустимого состояния: какой
элемент следа отсутствует и каким обращением он заводится. Платформа MUST NOT
отклонять молча и MUST NOT требовать, чтобы правильную последовательность агенту
сообщил человек.

#### Scenario: Отказ называет следующее обращение
- **WHEN** агентская запись отклонена за отсутствие Agent Run
- **THEN** ответ называет обращение, которым Agent Run открывается
- **AND** агент может продолжить, не спрашивая человека

#### Scenario: Отказ за неадоптированную задачу отличается от отказа за отсутствие run
- **WHEN** Agent Run назван, но его задача не адоптирована в этом репозитории
- **THEN** ответ называет именно это, а не отсутствие run
