# AI-Native Git Platform: Multi-Repository SDD / OpenSpec Architecture

## 1. Purpose

This document defines requirements and a target concept for integrating Spec-Driven Development (SDD) and OpenSpec-style workflows directly into an AI-native Git platform.

The core idea is to move beyond the conventional model where specifications are stored inside a single repository.

A complex software system usually consists of:

- multiple repositories;
- multiple deployable components;
- shared libraries;
- APIs and event contracts;
- infrastructure repositories;
- CI/CD repositories;
- database migrations;
- shared architecture rules;
- security and compliance constraints;
- multiple AI agents working in parallel.

Therefore, specifications and engineering changes must be modeled at the **system level**, not only at the repository level.

The platform should treat SDD as a first-class engineering subsystem.

---

# 2. Core Principle

The primary conceptual entity should not be a Git repository.

It should be a **System** or **Engineering Workspace**.

Traditional Git platforms usually model projects like this:

```text
Organization
    │
    ├── repo-a
    ├── repo-b
    └── repo-c
```

An AI-native platform should model them like this:

```text
Organization
    │
    └── System: "Enterprise Git Platform"
          │
          ├── Capabilities
          │     ├── Authentication
          │     ├── Repository Storage
          │     ├── Git Protocol
          │     ├── CI/CD
          │     └── Audit
          │
          ├── Components
          │     ├── auth-service
          │     ├── git-service
          │     ├── runner
          │     └── web-ui
          │
          └── Repositories
                ├── git-core.git
                ├── api.git
                ├── web.git
                └── runner.git
```

Key distinction:

- **Repository** is a physical unit of source code and Git history.
- **Capability** is a logical unit of system behavior.
- **Component** is a logical or deployable implementation unit.
- **System** is the engineering boundary in which specifications, architecture and changes are coordinated.

A single capability may affect many repositories.

Example:

```text
Capability: Repository Storage

Affected repositories:
- git-core
- storage-sdk
- api
- migration-tool
- operator
```

Specifications should therefore belong primarily to capabilities, components or the system itself, not to individual repositories.

---

# 3. Engineering Workspace

The platform should introduce a first-class entity called `Engineering Workspace`, `System Workspace`, or simply `System`.

Example:

```yaml
workspace:
  id: enterprise-git
  name: Enterprise Git Platform

repositories:
  - id: git-core
    url: git://platform/git-core.git

  - id: api
    url: git://platform/api.git

  - id: web
    url: git://platform/web.git

  - id: runner
    url: git://platform/runner.git
```

A workspace contains:

```text
Engineering Workspace
      │
      ├── repositories
      ├── specs
      ├── architecture
      ├── capabilities
      ├── components
      ├── contracts
      ├── dependencies
      ├── initiatives
      ├── policies
      ├── agents
      └── context snapshots
```

The workspace is the boundary within which cross-repository changes can be analyzed and executed.

---

# 4. Specification Hierarchy

Specifications should not be owned exclusively by repositories.

The platform should support several levels of specification.

Recommended hierarchy:

```text
specs/

system/
├── security/
├── availability/
├── audit/
├── compatibility/
└── observability/

capabilities/
├── authentication/
├── repository-storage/
├── git-protocol/
├── ci/
├── authorization/
└── artifacts/

components/
├── git-service/
├── api-gateway/
├── auth-service/
└── runner/

contracts/
├── git-api/
├── events/
├── runner-protocol/
└── storage-api/

repositories/
├── git-core/
├── api/
└── runner/
```

Conceptually:

```text
                     SYSTEM SPEC
                         │
              ┌──────────┼──────────┐
              ▼          ▼          ▼
         Capability   Capability   Capability
             spec        spec         spec
              │
        ┌─────┴─────┐
        ▼           ▼
    component    component
        │
        ▼
   repositories
```

Repository-local specifications are still useful, but they should describe implementation-specific behavior.

Global system behavior should not be copied into multiple repositories.

The platform must avoid specification drift caused by duplicated specifications.

---

# 5. OpenSpec Compatibility

OpenSpec should be treated as a supported representation and workflow format, but the internal platform model should be broader.

The system may support import/export using structures such as:

```text
openspec/
├── specs/
├── changes/
├── config.yaml
└── archive/
```

However, the internal model should not be constrained to filesystem Markdown.

A better architecture is:

```text
OpenSpec Markdown  ──┐
                     │
Custom YAML       ───┼──► Engineering Knowledge Graph
                     │
API / MCP         ───┤
                     │
Web UI            ───┘
```

OpenSpec becomes a protocol or representation adapter.

---

# 6. Initiative: Cross-Repository Change

A normal OpenSpec change is typically:

```text
Change
  proposal
  specs
  design
  tasks
```

For multi-repository development the platform should introduce a higher-level entity:

```text
Initiative
      │
      ├── Global Proposal
      ├── Global Specs
      ├── Architecture
      ├── Contracts
      ├── Compatibility
      ├── Migration
      ├── Rollout
      │
      ├── Change: git-core
      ├── Change: API
      ├── Change: Web
      └── Change: Operator
```

Example:

```text
INIT-238
Add geo-replicated repository storage
```

Child repository changes:

```text
CHANGE-1004 git-core
CHANGE-1005 storage-sdk
CHANGE-1006 operator
CHANGE-1007 API
```

The Initiative is the primary unit of system-wide engineering change.

---

# 7. Change Dependency DAG

Changes inside an Initiative are not merely a list.

They must form a dependency graph.

Example:

```text
storage-sdk
     │
     ▼
git-core
     │
     ├─────────► API
     │
     ▼
 operator
```

The platform must support dependencies such as:

```text
CHANGE-1005 must complete before CHANGE-1004
CHANGE-1004 must complete before CHANGE-1007
CHANGE-1004 must complete before integration testing
```

The DAG should be usable by:

- humans;
- AI planners;
- CI/CD;
- scheduling;
- execution orchestration;
- review gates.

---

# 8. Cross-Repository Dependency Graph

Repository dependencies must be first-class data.

The platform should know not only that one repository depends on another, but also the semantic meaning of the dependency.

Suggested dependency types:

```text
LIBRARY_DEPENDENCY
API_CONSUMER
API_PROVIDER
EVENT_PRODUCER
EVENT_CONSUMER
DATABASE_OWNER
PROTOCOL_IMPLEMENTATION
DEPLOYMENT_DEPENDENCY
SPEC_DEPENDENCY
CONFIGURATION_DEPENDENCY
SCHEMA_DEPENDENCY
RUNTIME_DEPENDENCY
TEST_DEPENDENCY
```

Example:

```text
api-service
   --uses crate--> auth-sdk

web-ui
   --uses API--> api-service

git-service
   --publishes event--> audit-service

runner
   --implements protocol--> ci-controller
```

This dependency graph enables automatic change impact analysis.

---

# 9. Spec Impact Analysis

When a specification or requirement changes, the platform should automatically identify the affected engineering surface.

Conceptual flow:

```text
Changed Requirement
       │
       ▼
Capabilities affected
       │
       ▼
Contracts affected
       │
       ▼
Components affected
       │
       ▼
Repositories affected
       │
       ▼
Tests affected
       │
       ▼
Deployments affected
```

Example:

```text
Requirement:
Repository MUST support S3 SSE-KMS.
```

Impact analysis may produce:

```text
repository-storage spec
         │
         ├── git-core
         │     └── storage module
         │
         ├── operator
         │     └── S3 configuration
         │
         ├── API
         │     └── storage config DTO
         │
         └── integration-tests
```

The system should propose:

```text
Suggested initiative scope:

✓ git-core
✓ operator
✓ api
? admin-ui
✓ integration-tests
```

A human or authorized agent may confirm or modify the scope.

---

# 10. Context Snapshot

Every Initiative should have an immutable context snapshot.

This snapshot records the exact engineering state used for planning and implementation.

Example:

```yaml
context_snapshot:

  specs:
    revision: 97ac38...

  repositories:

    git-core:
      commit: 17ea329...

    api:
      commit: 8bd912...

    operator:
      commit: d991ba...

  contracts:
    repository-api: v3.2

  dependencies:
    storage-sdk: 1.7.4
```

This enables reproducibility.

The platform should be able to answer:

> What exact system state did the agent use when producing this design?

The snapshot should include, where applicable:

- specification revisions;
- repository commit SHAs;
- contract versions;
- architecture revisions;
- policy revisions;
- dependency versions;
- environment assumptions;
- model and agent identity.

---

# 11. Agent Context Pack

One of the main AI-native features should be automatic context assembly.

Instead of giving an agent the entire workspace, the platform creates a minimal, task-specific `Context Pack`.

Example task:

```text
TASK-2831
Implement S3 KMS support
```

Generated context:

```text
Global:
    engineering principles
    security policies

Relevant specs:
    repository-storage
    encryption

Relevant architecture:
    storage architecture
    KMS ADR

Relevant contracts:
    StorageProvider trait

Repositories:
    git-core@17ea329
    storage-sdk@312cb91

Relevant source:
    /src/storage/**
    /src/config/**

Relevant tests:
    storage integration tests

Related changes:
    INIT-238
```

The purpose is to reduce:

- token usage;
- irrelevant source loading;
- accidental architectural drift;
- inconsistent assumptions between agents.

---

# 12. Multi-Repository Agent Workspace

A normal Git worktree is:

```text
worktree = repository + branch
```

An AI-native platform should support:

```text
Agent Workspace
      │
      ├── git-core      branch ai/init-238
      ├── api           branch ai/init-238
      ├── operator      branch ai/init-238
      └── tests         branch ai/init-238
```

Example metadata:

```yaml
agent_workspace:
  initiative: INIT-238

  repositories:
    git-core:
      base: main
      branch: ai/INIT-238/git-core

    api:
      base: main
      branch: ai/INIT-238/api
```

The workspace should be treated as one logical development environment.

Required capabilities:

- coordinated branch creation;
- synchronized rebasing;
- workspace-level status;
- workspace-level diff;
- workspace-level validation;
- workspace-level CI;
- workspace cleanup;
- snapshot/restore.

---

# 13. Global Initiative Identifier

Every cross-repository change must have a global identifier.

Example:

```text
INIT-238
```

This identifier should be propagated through:

```text
Specification
Design
Task
Commit
Branch
Pull Request
CI Build
Artifact
Release
Deployment
Incident
```

Traceability example:

```text
Requirement
    ↓
INIT-238
    ↓
Design decision
    ↓
TASK-1021
    ↓
commit a73f21
    ↓
PR #817
    ↓
test STORAGE-IT-17
    ↓
build #9237
    ↓
release 4.7.0
```

---

# 14. Requirement Identifiers

Requirements should have stable identifiers.

Example:

```text
REQ-STORAGE-001
REQ-STORAGE-002
REQ-SECURITY-017
```

Scenarios:

```text
SCN-STORAGE-008
```

Architecture decisions:

```text
ADR-STORAGE-014
```

Tasks:

```text
TASK-8192
```

Tests:

```text
TEST-STORAGE-142
```

This creates a graph:

```text
REQ
 │
 ├── SCENARIO
 │
 ├── ADR
 │
 ├── CODE
 │
 └── TEST
```

The system should calculate requirement coverage.

Example:

```text
Requirement coverage

REQ-001
   design     ✓
   code       ✓
   tests      ✓

REQ-002
   design     ✓
   code       ✓
   tests      ✗
```

---

# 15. Engineering Traceability

The platform should answer questions such as:

> Why does this line of code exist?

Example trace:

```text
src/storage/s3.rs:271
    ↓
commit a73f21
    ↓
TASK-1021
    ↓
INIT-238
    ↓
REQ-STORAGE-071
```

The reverse should also work:

> Which code implements REQ-STORAGE-071?

Possible result:

```text
REQ-STORAGE-071

Implemented by:
- git-core/src/storage/s3.rs
- operator/src/config/storage.rs

Verified by:
- TEST-STORAGE-142
- TEST-STORAGE-190
```

---

# 16. Spec Drift Detection

The platform should continuously detect divergence between specifications and implementation.

Three verification levels are recommended.

## Level 1: Structural Verification

Examples:

- linked source file no longer exists;
- requirement has no implementation link;
- specification references removed component;
- test referenced by requirement was deleted.

## Level 2: Contract Verification

Examples:

- OpenAPI schema changed but spec did not;
- protobuf schema changed;
- event schema changed;
- CLI interface changed;
- database migration changes expected compatibility.

## Level 3: Semantic AI Verification

AI compares specification and code changes.

Example diff:

```diff
-token expiration = 30 min
+token expiration = 60 min
```

Specification:

```text
Sessions SHALL expire after 30 minutes.
```

Generated warning:

```text
Potential spec drift detected.

REQ-AUTH-014

Expected:
30 minutes

Implementation:
60 minutes
```

Semantic verification should be advisory unless policy marks it as blocking.

---

# 17. Contract Registry

Cross-repository systems need explicit contracts.

The platform should maintain a registry for:

```text
contracts/

api/
events/
protobuf/
database/
cli/
configuration/
protocols/
```

Example:

```text
CONTRACT-EVENT-RepositoryCreated-v3
```

Consumers:

```text
audit-service
index-service
billing-service
```

When a contract changes from:

```text
v3 → v4
```

the system should calculate consumer impact.

Example:

```text
Producer updated       ✓

Consumers:
audit-service          ✓
index-service          ✗
billing-service        ✗
```

Initiative closure may be blocked depending on compatibility policy.

---

# 18. Compatibility as Part of SDD

Compatibility must be explicit.

Suggested artifact:

```text
compatibility.md
```

Example:

```yaml
compatibility:

  api:
    backward: true

  database:
    rolling_upgrade: true

  events:
    old_consumers_supported: true

  storage:
    downgrade_supported: false
```

CI should validate these claims where possible.

Instead of only:

```text
tests passed
```

the platform should provide:

```text
SPEC compliance        ✓
API compatibility      ✓
DB migration safety    ✓
Event compatibility    ✓
Security policies      ✓
```

---

# 19. Migration and Rollout Model

Complex changes often require multiple deployment steps.

The Initiative should support rollout metadata.

Example:

```yaml
rollout:
  strategy: phased

  phases:
    - deploy storage-sdk
    - deploy git-core
    - enable compatibility mode
    - deploy API
    - migrate existing repositories
    - enable new behavior
```

The platform should model:

- feature flags;
- version skew;
- rolling upgrades;
- backward compatibility;
- downgrade support;
- migration checkpoints;
- rollback conditions.

---

# 20. Cross-Repository CI

Traditional CI:

```text
commit → repository pipeline
```

The platform should add:

```text
Initiative
    ↓
Cross Repository CI
```

Example:

```text
git-core@branch1
api@branch2
operator@branch3
web@branch4
```

These branches represent a virtual system version.

Integration model:

```text
          INIT-238
             │
    ┌────────┼────────┐
    ▼        ▼        ▼
 git-core   API    operator
    │        │        │
    └────────┼────────┘
             ▼
      integration env
             │
             ▼
      system tests
```

Cross-repository CI should support:

- dependency-aware builds;
- contract verification;
- integration environments;
- system tests;
- compatibility tests;
- security checks;
- Initiative-level status.

---

# 21. Virtual System Revision

Introduce a first-class `System Revision`.

Example:

```text
sysrev-72811
```

Definition:

```yaml
revision: sysrev-72811

repositories:
  git-core:  1b23...
  api:       4f98...
  web:       02bc...
  runner:    d823...

spec_revision:
  19ac...
```

This is analogous to a Git commit SHA for the whole system.

Usage examples:

```text
production = sysrev-72811
staging    = sysrev-73102
INIT-238   = sysrev-73177
```

This allows:

- reproducible deployment;
- reproducible testing;
- change comparison;
- AI context pinning;
- system-level rollback;
- environment drift detection.

---

# 22. Agent as First-Class Identity

AI agents should not be treated merely as anonymous API clients.

Suggested entity:

```text
Agent
├── identity
├── model
├── capabilities
├── permissions
├── sessions
├── tasks
└── actions
```

Examples:

```text
architect-agent
security-agent
rust-agent
qa-agent
review-agent
```

Workflow example:

```text
proposal
     │
     ▼
architect-agent
     │
     ▼
security-agent review
     │
     ▼
rust-agent implementation
     │
     ▼
qa-agent verification
```

---

# 23. Agent Provenance

Every generated artifact should record provenance.

Example:

```text
Artifact:
design.md

Generated by:
agent/architect-17

Model:
GPT-X

Context snapshot:
CTX-98172

Human approved:
yes
```

Useful provenance fields:

- agent identity;
- model;
- model version if known;
- execution timestamp;
- context snapshot;
- source revision;
- tool permissions;
- linked task;
- review status;
- human approvals.

---

# 24. Agent Permissions and Separation of Duties

Different agents should have different permissions.

Example:

```text
architect-agent:
    specs: write
    design: write
    code: read

developer-agent:
    specs: read
    design: read
    code: write

review-agent:
    all: read
    approval: write

security-agent:
    security-review: write
```

This enables separation of duties between AI roles.

A platform should support permission policies for:

- specification changes;
- architecture changes;
- source code;
- CI configuration;
- secrets;
- deployments;
- approvals;
- merge actions.

---

# 25. Human Approval Policies

Human approval should be policy-driven.

Example:

```yaml
approval:

  security:
    human_required: true

  public_api:
    human_required: true

  database_schema:
    human_required: true

  authorization:
    human_required: true

  internal_refactoring:
    human_required: false

  documentation:
    human_required: false
```

Possible policy inputs:

- capability;
- repository;
- risk score;
- public API impact;
- database impact;
- security impact;
- production impact;
- agent trust level.

---

# 26. Hierarchical Engineering Policies

Policies should support inheritance.

```text
Organization Policy
        ↓
System Policy
        ↓
Capability Policy
        ↓
Repository Policy
```

Example:

```text
Organization:
    Rust unsafe forbidden

System:
    PostgreSQL only

Capability storage:
    S3 operations must be idempotent

Repository git-core:
    no async_trait
```

An agent receives a composed effective policy.

Conflicts must be explicitly detected.

---

# 27. Architecture Knowledge Graph

The internal model should be a typed engineering graph.

Recommended node types:

```text
System
Capability
Component
Repository
Requirement
Scenario
Contract
ADR
Initiative
Change
Task
Commit
Branch
PullRequest
Test
Build
Artifact
Deployment
Agent
Policy
ContextSnapshot
SystemRevision
```

Suggested relationship types:

```text
IMPLEMENTS
DEPENDS_ON
SATISFIES
VERIFIED_BY
CHANGED_BY
CONSUMES
PRODUCES
SUPERSEDES
OWNED_BY
AFFECTS
DEPLOYED_AS
DEFINED_IN
PART_OF
BLOCKS
REQUIRES
GENERATED_BY
APPROVED_BY
```

Example:

```text
REQ-102
   │ implemented_by
   ▼
Component Storage
   │ source
   ▼
git-core
   │ changed_by
   ▼
commit A
   │ verified_by
   ▼
TEST-821
```

Markdown should be treated as a view or interchange format over this graph.

---

# 28. AI Query Interface

The platform should support high-level semantic engineering questions.

Examples:

```text
Which repositories implement Repository Storage?

Which current initiatives affect authentication?

Why does this code exist?

Which requirements are not covered by tests?

What services consume RepositoryCreatedEvent?

What changes are required if StorageProvider v2 is introduced?

Which repositories must be modified for this requirement?

Which system revisions are currently deployed?

Which initiatives were implemented using an outdated architecture context?
```

This interface can be exposed through:

- REST;
- GraphQL;
- MCP;
- agent-native RPC;
- CLI;
- Web UI.

---

# 29. Suggested Change Lifecycle

Recommended lifecycle:

```text
User request
     │
     ▼
Intent Analysis
     │
     ▼
Impact Analysis
     │
     ▼
Initiative Creation
     │
     ▼
Context Snapshot
     │
     ▼
Proposal
     │
     ▼
Requirements / Delta Specs
     │
     ├────────────┐
     ▼            ▼
Architecture   Security
     │            │
     ├──────┬─────┘
     ▼      ▼
Contracts  Data Model
     │
     ▼
Compatibility
     │
     ▼
Migration / Rollout
     │
     ▼
Repository Changes
     │
     ▼
Task DAG
     │
     ▼
Agent Workspaces
     │
     ▼
Implementation
     │
     ▼
Cross-Repo CI
     │
     ▼
Spec Verification
     │
     ▼
Review / Approval
     │
     ▼
Merge
     │
     ▼
System Revision
     │
     ▼
Archive / New Current Specs
```

---

# 30. Example End-to-End Scenario

User request:

```text
Add support for storing Git LFS objects in S3
with per-tenant encryption.
```

The platform performs:

```text
                    User request
                         │
                         ▼
                 Intent analysis
                         │
                         ▼
              affected capability
                 git-lfs-storage
                         │
                         ▼
                dependency graph
                         │
          ┌──────────────┼──────────────┐
          ▼              ▼              ▼
      lfs-service       api         operator
          │              │              │
          └──────────────┼──────────────┘
                         ▼
                 creates Initiative
                         │
                         ▼
                  context snapshot
                         │
                         ▼
              proposal/spec/design
                         │
                         ▼
                human/AI approval
                         │
                         ▼
               multi-repo workspace
                         │
                         ▼
                 implementation
                         │
                         ▼
                  cross-repo CI
                         │
                         ▼
                 spec verification
                         │
                         ▼
                       merge
```

The user should not need to manually explain all repository relationships to the agent.

The platform should provide this context automatically.

---

# 31. Suggested Internal Naming

The subsystem should probably not be called simply `OpenSpec`.

OpenSpec is only one supported specification format.

Possible names:

```text
Engineering Intelligence Layer
Engineering Context
System Specification Graph
Engineering Knowledge Layer
Development Intelligence Graph
System Engineering Graph
```

One possible architecture:

```text
┌─────────────────────────────────────────────────────┐
│                    AI AGENTS                        │
└──────────────────────┬──────────────────────────────┘
                       │
                  Context API
                       │
┌──────────────────────▼──────────────────────────────┐
│          ENGINEERING INTELLIGENCE LAYER             │
│                                                     │
│  Specs       Architecture      Requirements         │
│  Changes     Dependencies      Contracts            │
│  Tasks       Policies          Context snapshots    │
│                                                     │
│                Knowledge Graph                      │
└──────────────┬─────────────────────────┬────────────┘
               │                         │
          OpenSpec API               Git API
               │                         │
┌──────────────▼─────────────────────────▼────────────┐
│                    GIT PLATFORM                     │
│                                                    │
│ repositories / refs / commits / PR / worktrees     │
│ CI / artifacts / releases / deployments            │
└────────────────────────────────────────────────────┘
```

---

# 32. OpenSpec as Adapter, Not Core Domain

Recommended approach:

```text
                   Internal Domain Model
                           │
            ┌──────────────┼──────────────┐
            ▼              ▼              ▼
        OpenSpec        REST API          UI
        adapter          adapter        adapter
```

The platform may provide:

```text
Import OpenSpec
Export OpenSpec
Validate OpenSpec
Synchronize OpenSpec
Render OpenSpec
```

But internal relationships should be represented as typed entities.

---

# 33. Proposed MVP

A practical first version should focus on the most differentiating capabilities.

## MVP Requirement 1: System / Workspace

A System can include multiple repositories.

## MVP Requirement 2: Capability Registry

Capabilities exist independently from repositories.

## MVP Requirement 3: Central Specifications

Specifications are stored at system/capability/component level.

OpenSpec-compatible Markdown representation is supported.

## MVP Requirement 4: Initiative

A cross-repository feature/change is represented by a global Initiative.

## MVP Requirement 5: Repository Change

An Initiative contains one or more repository-specific Changes.

## MVP Requirement 6: Dependency DAG

Repositories, components and Changes can have explicit dependencies.

## MVP Requirement 7: Context Snapshot

Each Initiative records pinned specification and repository revisions.

## MVP Requirement 8: Agent Workspace

An agent can work with multiple coordinated repositories/worktrees.

## MVP Requirement 9: Cross-Repository CI

The platform can build and test a virtual version of multiple repositories together.

## MVP Requirement 10: Traceability

At minimum:

```text
spec
  ↓
initiative
  ↓
task
  ↓
commit
  ↓
test
```

must be represented and queryable.

---

# 34. Phase 2 Capabilities

After MVP:

- requirement IDs;
- contract registry;
- system revisions;
- impact analysis;
- compatibility policies;
- semantic spec drift detection;
- agent role permissions;
- automatic context packs;
- architecture knowledge graph;
- AI review workflow;
- rollout modeling;
- deployment traceability.

---

# 35. Phase 3 Capabilities

Longer-term:

- AI-based automatic Initiative decomposition;
- dependency inference from code;
- automatic contract discovery;
- requirement-to-code mapping;
- test coverage inference;
- autonomous low-risk changes;
- agent reputation/trust model;
- architecture policy enforcement;
- multi-agent planning;
- cross-repository merge orchestration;
- system-wide rollback;
- automated migration planning;
- architecture drift detection;
- continuous system understanding.

---

# 36. Key Product Differentiator

The main differentiator should be:

> The Git platform understands the software system as a whole, not merely as a collection of repositories.

Traditional Git hosting focuses on:

```text
repo
commit
branch
pull request
pipeline
```

The proposed platform adds:

```text
system
capability
requirement
architecture
contract
initiative
context
agent
system revision
```

This transforms the Git server from a source-code repository into an **operational environment for software engineering**.

---

# 37. AI-Native Development Principle

The desired user experience should be:

```text
User:
"Add geo-replicated S3 storage."
```

Instead of requiring the user to explain:

- which repositories are involved;
- which services consume the contract;
- what APIs are affected;
- which integration tests need changes;
- what architecture rules apply;

the platform should derive this information.

Desired flow:

```text
User Intent
    ↓
Engineering Context
    ↓
Affected Capabilities
    ↓
Affected Components
    ↓
Affected Repositories
    ↓
Initiative
    ↓
Agent Execution
    ↓
Verification
```

The agent works with the system's engineering model rather than rebuilding system understanding from source code on every task.

---

# 38. Final Architectural Principle

The architecture should separate responsibilities into three layers.

```text
┌──────────────────────────────────────────────┐
│ AI / HUMAN ENGINEERING INTERACTION           │
│                                              │
│ prompts, planning, review, execution         │
├──────────────────────────────────────────────┤
│ ENGINEERING INTELLIGENCE                     │
│                                              │
│ specs                                        │
│ requirements                                 │
│ architecture                                 │
│ contracts                                    │
│ initiatives                                  │
│ dependencies                                 │
│ policies                                     │
│ context snapshots                            │
│ traceability                                 │
├──────────────────────────────────────────────┤
│ SOFTWARE DELIVERY PLATFORM                   │
│                                              │
│ Git repositories                             │
│ refs / commits                               │
│ worktrees                                    │
│ pull requests                                │
│ CI/CD                                        │
│ artifacts                                    │
│ deployments                                  │
└──────────────────────────────────────────────┘
```

The most important rule is:

> **AI reasons, the Engineering Intelligence Layer preserves and structures system knowledge, and Git/CI executes and verifies changes.**

OpenSpec can be an excellent compatible format and workflow, but the platform should generalize the concept into a system-level, multi-repository engineering model.
