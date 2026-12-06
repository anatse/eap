# EAP — AI software engineering platform

**One specification. A team of agents. A result you can verify.**

EAP is a self-hosted platform for engineering teams that want to delegate software development to AI agents without losing control of requirements, access, or acceptance.

Coordinate external coding agents over MCP and managed workers in Kubernetes. Connect their work to versioned OpenSpec requirements, candidate commits, merge requests and verification evidence. Decide whether an engineering change is ready based on recorded checks, not just an agent's report.

**English · [Русский](README.ru.md)**

[Download the verified online demo installer](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4) · [Installation](DEMO.md) · [See the engineering workflow](docs/agent-delivery.md) · [Project direction](openspec/project.md)

**First engineering case:** [Don't trust the agent. Verify the result.](docs/cases/evidence-gated-acceptance.md) — a real failed behavioral check blocked a merge; the managed continuation limitation is documented.

## From specification to verified change

```mermaid
flowchart TD
    S["OpenSpec requirements and acceptance scenarios"] --> W["Engineering change / work graph"]
    W --> A["External coding agent via MCP"]
    W --> B["Managed worker in Kubernetes"]
    A --> C["Candidate commits and merge requests"]
    B --> C
    C --> V["Declared checks and acceptance evidence"]
    V --> G{"Configured acceptance gate"}
    G -->|Evidence missing or check failed| W
    G -->|Conditions satisfied| R["Ready for next transition"]
    R -.-> D["Target-environment promotion: roadmap"]
```

EAP calls this direction **Proof-Driven Delivery**: make evidence, not generated code or agent confidence, the basis for advancing an engineering change. Full intent-to-deployment automation remains a goal, not a claim of current capability.

![Current EAP change view showing tasks, agent runs, an open merge request and a recorded validation check](docs/images/eap-change-checks.png)

*Current interface with sample data. The screenshot illustrates the review surface, not a benchmark of autonomous delivery.*

## Why EAP?

- **Coordinate work, not just agent sessions.** Split a change into work packages with dependencies across repositories. Run independent tasks in parallel.
- **Keep agents within assigned scope.** Policies govern access and actions. Developers can use their existing MCP-capable harness; managed workers use configured images, models and skills.
- **Make results reviewable.** Link requirements, tasks, agent runs, candidate revisions, merge requests and checks. Configured rules can require evidence or human approval before a transition.
- **Keep infrastructure under your control.** Self-host the platform, configure model providers (including private inference), and use isolated Kubernetes validation jobs or integrate existing CI.
- **See reported usage.** Managed model calls pass through the Model Gateway, with configured budgets and recorded usage. The long-term metric is the cost of an accepted result, not simply tokens consumed.

## A concrete example: reject expired sessions

1. Define `REQ-AUTH-001` in OpenSpec: reject an expired session and allow a current session.
2. Assign the authentication change to an external MCP agent and regression tests to a managed worker, with dependencies where necessary.
3. Review the candidate revision and run declared validation in Kubernetes or collect checks from existing CI.
4. If obligatory evidence is absent or a check fails, a configured gate can prevent advancement.

![Requirement and acceptance scenarios in the current EAP interface](docs/images/eap-specification.png)

[Illustrated walkthrough](docs/agent-delivery.md) · [Experiment and results](docs/cases/evidence-gated-acceptance.md) · [Example specification](demo/fixtures/agent-showcase/openspec/specs/session-authentication/spec.md) · [Evidence gates](openspec/specs/evidence-gated-transitions/spec.md)

## Try EAP

The Linux Docker Compose demo provides a running UI, sample repositories and a seeded merge request. It is an evaluation environment, not a production deployment or an end-to-end live multi-agent demonstration.

[Download the public demo installer](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4). The published bundle passed [Demo smoke](https://github.com/anatse/eap/actions/runs/47145456754) (seed, API, web, authenticated Git clone). It downloads prebuilt images; it is not an offline distribution. See the [installation guide](DEMO.md) for a repository-based packaging option. The **published release** uses pinned application images; a package built from current `main` is a separate, unverified evaluation build. Managed agent execution and Kubernetes validation require additional infrastructure and configuration. Do not enter real credentials in the disposable demo: its dev-mode Vault does not preserve encryption keys across restarts. See the [installation safety notes](DEMO.md).

## What is available today?

| Capability | Current scope |
| --- | --- |
| Specification-driven work | Versioned OpenSpec requirements, engineering changes, work packages and dependencies |
| Agent execution | External MCP agents and managed Kubernetes workers; scoped policies and task context |
| Observability | Run history, linked artifacts, reported usage and optional detailed journals; checkpoint continuation in supported workflows |
| Verification | Candidate-linked checks, isolated validation jobs, configured acceptance gates and merge rules |
| Git and CI | Git hosting, branch protection, merge requests, webhooks and external CI check ingestion |
| Model management | Configured providers, deployments, worker profiles and managed model budgets |
| Environments | Versioned architecture and configured development-environment verification; automated promotion is roadmap |

![Managed agent run with task, specification and journal](docs/images/eap-agent-run.png)

![Organization model deployments and worker roles](docs/images/eap-model-settings.png)

[Engineering changes](openspec/specs/engineering-change/spec.md) · [Managed execution](openspec/specs/managed-agent-execution/spec.md) · [Model Gateway](openspec/specs/model-gateway/spec.md) · [Development verification](openspec/specs/architecture-driven-dev-verification/spec.md)

## Where EAP fits

| Tool | Primary focus |
| --- | --- |
| [OpenSpec](https://github.com/Fission-AI/OpenSpec) | Versioned requirements, proposals and tasks in a repository |
| [Orca](https://github.com/stablyai/orca) | Launching and supervising coding agent sessions with separate Git worktrees |
| EAP | Coordinating engineering changes across people and agents, with scoped execution and evidence-linked acceptance |

EAP uses OpenSpec and complements external coding harnesses. It is not intended to replace every developer tool. See the [comparison using the same requirement](docs/spec-workflows.md).

## Direction and evidence

The project aims to deliver changes from intent to deployment with deterministic evidence at each transition, using cost-efficient models where they can meet the acceptance criteria. The key measures are the proportion of accepted changes without human intervention outside declared gates and the cost per accepted change.

This is an active engineering hypothesis. The [November 19, 2026 baseline](openspec/project.md) recorded **0 accepted trials out of 24**; incomplete cost reporting prevented calculating a cost per accepted result. This baseline does not establish autonomous delivery reliability or cost savings.

[Current roadmap and benchmark context](openspec/project.md) · [Contribution guide](CONTRIBUTING.md) · [Security](SECURITY.md)

## For contributors

[Contribution guide](CONTRIBUTING.md) · [Architecture](docs/ru/manual/09-architecture-model.md) · [Deployment and operations (RU)](docs/ru/manual/13-devops-and-deployment.md) · [Agent working agreement](openspec/specs/agent-working-agreement/spec.md). The [previous developer README](https://github.com/anatse/eap/blob/120f0ead074ff9223f60fb4d98c3f1e399c427b4/README.md) is retained in Git history for reference; consult the current contracts and deployment guide before running its historical commands.

## License

EAP is source-available under [Business Source License 1.1](LICENSE), not currently open source. Non-production evaluation, testing, internal development, demonstration and research are permitted under its terms. Production use requires separate licensing. The stated Change Date is September 4, 2030, subject to the license's per-version conversion terms.
