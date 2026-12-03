# EAP

**One specification. A team of agents. A result you can verify.**

EAP is a self-hosted development platform for teams that use several coding agents on the same engineering change. An external agent can work from a developer’s existing harness through MCP while a managed agent runs as a Kubernetes Job. They can work in parallel on separate packages of the same OpenSpec change, with dependencies for work that must run in order.

EAP connects the specification to the assigned tasks, agent runs, code, and verification for the candidate revision. The team can see what changed, who or what produced it, and which conditions must be met to move it forward.

**English · [Русский](README.ru.md)**

[Run the Compose demo](DEMO.md) · [Download the demo](https://github.com/anatse/eap/releases/latest/download/eap-demo.tar.gz) · [Compare OpenSpec, Orca, and EAP](#openspec-orca-and-eap)

![OpenSpec in the current EAP interface, showing a stable requirement ID and acceptance scenarios](docs/images/eap-specification.png)

*The repository’s specification view shows the behavior both agents are working toward. All screenshots on this page use sample data in the current interface.*

## How a change moves through EAP

1. **Define the outcome.** Capture the intent and write the behavior and acceptance scenarios in OpenSpec. Adopt the change into EAP to create tracked work. The engineering change holds work packages and their dependencies.
2. **Give agents bounded work.** Assign a package to a managed worker or connect an external agent through MCP. EAP can compile a context pack from the task, specifications, and repository. Policies govern the resources and actions available to the agent.
3. **Inspect the run.** Follow agent activity, linked artifacts, and reported usage. Where detailed journaling is enabled, inspect model rounds and tool calls. Supported workflows can resume work from a checkpoint after an interruption.
4. **Verify the candidate.** Run the declared checks on the candidate revision. The change view brings together tasks, runs, merge requests, and check results. Configured process transitions and merge rules can require recorded evidence or a human decision.

[Engineering change specification](openspec/specs/engineering-change/spec.md) · [Evidence gates](openspec/specs/evidence-gated-transitions/spec.md)

## Example · Reject expired sessions

A session service accepts expired sessions. The team records `REQ-AUTH-001` in OpenSpec with two acceptance scenarios: reject an expired session and allow a current session. An external agent in a developer’s harness can take the authentication task while a managed worker handles the regression tests on a separate branch or repository. Both tasks stay linked to the same engineering change.

Run the repository’s declared tests against the candidate in an isolated Kubernetes Job, or collect checks from an existing CI pipeline. Reviewers see the diff, the linked runs, and the checks for the candidate revision. If an obligatory scenario fails or its evidence is missing, a configured gate can stop the candidate from advancing.

![Current change view showing tasks, agent runs, an open merge request, and a successful validation check](docs/images/eap-change-checks.png)

*Playwright capture with sample data. This change has an open merge request and a recorded `agent/validate` result. The screenshot illustrates the review surface.*

[Walk through the scenario](docs/agent-delivery.md) · [Read the OpenSpec fixture](demo/fixtures/agent-showcase/openspec/specs/session-authentication/spec.md)

## What EAP brings together

| Tool or layer | What it does in the workflow |
| --- | --- |
| **OpenSpec and the work graph** | Store versioned requirements and scenarios. Break a change into packages across repositories, record dependencies, and let independent work proceed in parallel. |
| **External agents over MCP** | Developers keep their familiar harness. EAP lets an authorized agent read context, take a task, propose code, and report results within its assigned scope. |
| **Managed agents in Kubernetes** | The controller dispatches managed workers using configured images, models, and skills. Runs record task links, activity, and reported usage. |
| **Git and merge requests** | Keep the code, diffs, and candidate revisions. Protect branches, require reviews and checks, and track related merge requests as a change set. |
| **Kubernetes validation jobs** | Run declared build, test, and acceptance commands in an isolated job and attach results to the candidate. |
| **Jenkins and existing CI** | Send events through webhooks and consume check results from external automation. A deployment adapter can drive a configured Jenkins job and collect development environment verification. |
| **Model Gateway and context** | Managed calls use a configured model deployment and its budget. Context packs can bring requirements, linked files, and search results to a task under its access rules. |

[Managed execution](openspec/specs/managed-agent-execution/spec.md) · [Acceptance scenarios](openspec/specs/acceptance-scenario-execution/spec.md) · [Jenkins verification](openspec/specs/architecture-driven-dev-verification/spec.md)

## Where teams set the rules

**Organizations and systems.** Use organizations to manage teams, role grants, repositories, and the model catalog. Register related repositories in a system when they share a product specification or a change spans several codebases. This lets teams coordinate work while keeping permissions and worker availability explicit.

**Models and workers.** Configure providers and model deployments, including privately hosted inference. Bind a model and a worker profile to a role such as exploration or coding. Managed calls go through Model Gateway, where configured budgets and usage records give operators visibility.

![Organization models and agents settings showing a private provider, a model deployment, and managed worker roles](docs/images/eap-model-settings.png)

**Architecture and environments.** Keep components, dependencies, and deployment bindings in versioned `architecture.yaml`. A configured development environment can be verified against the expected component versions and settings, with the result linked to the change. The current workflow covers checks and development verification. Automated promotion across environments is on the roadmap.

[Architecture-driven development verification](openspec/specs/architecture-driven-dev-verification/spec.md) · [Model Gateway](openspec/specs/model-gateway/spec.md)

![Managed agent run in the current EAP interface with task, specification, and journal](docs/images/eap-agent-run.png)

## OpenSpec, Orca, and EAP

Choose based on what you want to make repeatable: writing requirements, coordinating agent sessions, or delivering a change across a team.

| Choose | When it fits | Example |
| --- | --- | --- |
| **OpenSpec** | Your repository and CI workflow already suit the team. You want a shared format for requirements, proposed changes, and tasks. | One developer writes the expected session behavior, hands the proposal to a coding assistant, and reviews a PR in the existing workflow. |
| **Orca by StablyAI** | Developers want a place to launch and supervise several agent sessions with separate Git worktrees. | Run one agent on the session fix and another on test coverage, then review their changes and checks with the Git host and CI. |
| **EAP** | Several people and execution environments share a specification, and you need the platform to track assignments, control permissions, and record the evidence for acceptance. | A developer’s external MCP agent implements the fix while a Kubernetes worker handles regression tests. The team reviews both runs, the candidate revision, its checks, and any required approval in the same change. |

EAP uses OpenSpec for requirements. A developer can keep using an external harness while the team uses EAP to dispatch managed work and account for the result.

[Detailed comparison on one change](docs/spec-workflows.md) · [OpenSpec](https://github.com/Fission-AI/OpenSpec) · [Orca](https://github.com/stablyai/orca)

## Try it or explore the design

The Linux Compose demo gives you the running UI, a seeded repository, and a merge request to inspect. Managed execution and Kubernetes validation require their own infrastructure and configuration.

The project direction extends this workflow from an engineering intent to deployment in a target environment, with explicit evidence at each transition.

[Demo installation](DEMO.md) · [Docker Hub images](https://hub.docker.com/r/anatolse/entegit) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Business Source License 1.1](LICENSE)
