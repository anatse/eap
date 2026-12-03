# Enterprise Git Platform

**English · [Русский](README.ru.md)**

**Self-hosted Git with a verifiable path from requirement to merge.**

Host your repositories, define changes in OpenSpec, and give coding agents scoped access to implement them. Review the resulting merge request with the requirement, code diff, and checks for the exact commit in view. Configure branch policies so the approvals and checks your team requires determine when a change can merge.

[Run the demo](DEMO.md) · [Download the Compose bundle](https://github.com/anatse/eap/releases/latest/download/eap-demo.tar.gz) · [Docker Hub](https://hub.docker.com/r/anatolse/entegit)

![Merge request for rejecting expired sessions, with a successful agent/validate check in the Builds tab](docs/images/requirement-check.png)

## Follow a change from specification to review

Say your team needs to reject expired sessions. The OpenSpec requirement `REQ-AUTH-001` describes both outcomes: reject a session after expiry, and keep accepting it while it is current.

1. **Define the behavior.** Commit the requirement and its scenarios to Git. The platform shows them in the repository’s **Specifications** view.
2. **Assign the change.** A coding agent with repository access takes the task, makes the change on a branch, runs validation, and opens a merge request linked to the requirement.
3. **Review the result.** Open the MR to inspect the diff and the `agent/validate` result shown above. Required checks and approvals can block the merge until the conditions are met.

[Walk through the scenario](docs/agent-delivery.md) · [Read the example requirement and scenarios](demo/fixtures/agent-showcase/openspec/specs/session-authentication/spec.md)

## What you can do

| Capability | What it gives your team |
| --- | --- |
| **Git hosting and review** | Clone and push over HTTPS or SSH. Browse files, history, and blame. Review diffs with inline comments and approvals. Protect branches and set merge conditions. |
| **Specifications and delivery** | Version OpenSpec requirements and scenarios alongside the code. Turn planned changes into assigned tasks and follow links through to commits, merge requests, and verification results. |
| **Coding agents** | Connect an external agent over MCP or run managed workers. Set access by repository, configure models and worker profiles, and inspect recorded agent activity. |
| **CI and verification** | Trigger existing CI with webhooks and report checks back to the merge request. With Kubernetes configured, run validation in isolated jobs. |
| **Code and architecture** | Search code and commit history. Use SCIP to find symbol definitions and references. Browse components and dependencies defined in `architecture.yaml`. |
| **Administration** | Manage organizations and repository access, configure Keycloak sign-in, mirror repositories, and inspect audit and cluster status. |

![Model catalog showing providers, deployments, skill sets, runtimes, and which repositories can use each worker profile](docs/ru/manual/images/agent-catalog-overview.jpg)

*The model catalog shows how providers and models connect to worker profiles and where those profiles can run.*

## How it compares with OpenSpec and Orca

| Project | Role in the workflow |
| --- | --- |
| **OpenSpec** | Organizes requirements, change proposals, and tasks as versioned files a team and its coding assistants can work from. Verification runs through the team’s tooling and CI. |
| **Orca by StablyAI** | Gives developers a workspace for coordinating coding agents in Git worktrees. Agents can work with an OpenSpec repository when configured for it. PR checks still come from the Git host and its CI. |
| **Enterprise Git Platform** | Hosts the Git repository and makes OpenSpec requirements visible in its UI. Connects a scoped agent’s work to merge requests, records checks against the commit, and enforces configured merge conditions. |

[Compare all three on the same requirement](docs/spec-workflows.md) · [Upstream OpenSpec](https://github.com/Fission-AI/OpenSpec) · [Orca by StablyAI](https://github.com/stablyai/orca)

## Try it on Linux

The Docker Compose demo starts the platform from pinned images. Open the Web UI, sign in, and review a seeded health-check change in `demo/sample-service`. You can also clone the seeded `demo/hello-world` repository. The expired-session scenario above has its own walkthrough.

[Install and explore the demo](DEMO.md) · [Download the Compose bundle](https://github.com/anatse/eap/releases/latest/download/eap-demo.tar.gz) · [Docker Hub](https://hub.docker.com/r/anatolse/entegit)

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Business Source License 1.1](LICENSE)
