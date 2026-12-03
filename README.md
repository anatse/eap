# EAP

**Self-hosted engineering agents, with evidence at each delivery gate.**

Give EAP an engineering change with a goal, requirements, and acceptance scenarios. Agents get tasks with the context and permissions they need. Reviewers can follow a result back to the task, the run that produced it, and the checks on the commit they are about to accept.

EAP is built for teams that want agents to carry out engineering work inside their own infrastructure. Managed workers can use privately hosted models, and external agents can connect through MCP. The platform keeps work, permissions, and verification records in one place across both execution paths.

**English · [Русский](README.ru.md)**

[Try the Docker Compose demo](DEMO.md) · [Download the demo](https://github.com/anatse/eap/releases/latest/download/eap-demo.tar.gz) · [Compare OpenSpec, Orca, and EAP](#openspec-orca-and-eap)

![Current EAP interface showing a completed managed run, its linked task and specification, token use, and the run journal](docs/images/eap-agent-run.png)

*Current interface rendered in Playwright with sample data. The run links back to the task and OpenSpec change. The journal shows the model round and tool call.*

## How a change moves through EAP

1. **Define the outcome.** Capture the intent and write the behavior and acceptance scenarios in OpenSpec. Adopt the change into EAP to create tracked work. The engineering change holds work packages and their dependencies.
2. **Give agents bounded work.** Assign a package to a managed worker or connect an external agent through MCP. EAP can compile a context pack from the task, specifications, and repository. Policies govern the resources and actions available to the agent.
3. **Inspect the run.** Follow agent activity, linked artifacts, and reported usage. Where detailed journaling is enabled, inspect model rounds and tool calls. Supported workflows can resume work from a checkpoint after an interruption.
4. **Verify the candidate.** Run the declared checks on the candidate revision. The change view brings together tasks, runs, merge requests, and check results. Configured process transitions and merge rules can require recorded evidence or a human decision.

[Engineering change specification](openspec/specs/engineering-change/spec.md) · [Evidence gates](openspec/specs/evidence-gated-transitions/spec.md)

## Example · Reject expired sessions

A session service accepts requests using expired tokens. In OpenSpec, `REQ-AUTH-001` defines two cases: reject an expired session and allow a valid session to reach the protected resource. The coding task implements the change and covers both cases. Reviewers inspect the proposed diff and the recorded validation result for its revision. If a required scenario fails, the configured gate can keep the candidate from advancing.

![Current change view showing tasks, agent runs, an open merge request, and a successful validation check](docs/images/eap-change-checks.png)

*Playwright capture with sample data. This change has an open merge request and a recorded `agent/validate` result. The screenshot illustrates the review surface.*

[Walk through the scenario](docs/agent-delivery.md) · [Read the OpenSpec fixture](demo/fixtures/agent-showcase/openspec/specs/session-authentication/spec.md)

## What the platform provides

| Area | Capabilities |
| --- | --- |
| **Agent execution** | Managed workers with configurable images, models, and skills. External agents connect through MCP with scoped grants. Task and run history let operators inspect attempts and their results. |
| **Model access** | An organization catalog for providers, deployments, and runtime assignments. Model Gateway applies configured budgets to managed calls and records reported usage. |
| **Context for agents** | Context packs for a task, OpenSpec requirements, semantic search, and code navigation. Agents can retrieve repository context through MCP under the same access rules. |
| **Change coordination** | Engineering changes with dependent work packages, task state, linked runs and artifacts, and a change set for related merge requests across repositories. |
| **Verification and control** | Repository-defined checks, isolated Kubernetes validation jobs when configured, evidence gates, human approvals, and a record of how a candidate was accepted. |
| **Source and integration** | Git storage, branch protection, merge requests, and CI webhooks connect the change to versioned code and existing build infrastructure. |

[Managed execution](openspec/specs/managed-agent-execution/spec.md) · [Context Fabric](openspec/specs/context-fabric/spec.md) · [Model Gateway](openspec/specs/model-gateway/spec.md) · [Run journal](openspec/specs/agent-run-journal/spec.md)

## OpenSpec, Orca, and EAP

The three address different parts of the same work. You can start with the same requirement to reject expired sessions.

| | Primary role | How the team reviews the result |
| --- | --- | --- |
| **OpenSpec** | Version requirements, proposals, and tasks in the repository so a person or coding assistant can implement a defined change. | The team runs its tests and uses its Git host and CI to review the change. |
| **Orca by StablyAI** | Coordinate coding agents in an IDE and isolate their work in Git worktrees. An agent can work from OpenSpec when configured for it. | Inspect the resulting PR and its checks. The Git host or CI records the check results. |
| **EAP** | Run engineering work as tracked packages with access policies, managed execution, and external MCP agents. Use OpenSpec as the specification layer. | Follow the requirement, task, run, and candidate revision in the change view. Enforce configured gates with recorded evidence. |

[Detailed comparison on one change](docs/spec-workflows.md) · [OpenSpec](https://github.com/Fission-AI/OpenSpec) · [Orca](https://github.com/stablyai/orca)

## Try it or explore the design

The Linux Compose demo gives you the running UI, a seeded repository, and a merge request to inspect. Managed execution and Kubernetes validation require their own infrastructure and configuration.

The project direction extends this workflow from an engineering intent to deployment in a target environment, with explicit evidence at each transition. The architecture describes how the platform is put together.

[Demo installation](DEMO.md) · [Docker Hub images](https://hub.docker.com/r/anatolse/entegit) · [Architecture](ARCHITECTURE.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Business Source License 1.1](LICENSE)
