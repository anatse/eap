# EAP — AI software engineering platform

**One specification. A team of agents. A result you can verify.**

Self-hosted, specification-driven engineering work with external MCP agents, managed Kubernetes workers and evidence-linked verification. Keep control of requirements, agent access, candidate revisions and acceptance.

The published Linux Docker Compose evaluation release uses pinned application images and provides sample repositories and a seeded merge request. It is not a production deployment: isolate it from untrusted networks and do not enter real credentials (dev-mode Vault loses its key across restarts). Managed execution and Kubernetes validation require additional infrastructure. Current source-tree packages with mutable tags are not covered by the release smoke test.

For image variants and infrastructure configuration, see the [deployment manual](https://github.com/anatse/eap/blob/main/docs/ru/manual/13-devops-and-deployment.md).

- [Download the evaluation installer](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4)
- [Engineering case: a failed behavioral check blocks a merge](https://github.com/anatse/eap/blob/main/docs/cases/evidence-gated-acceptance.md) — includes the current managed continuation limitation.
- [EAP project](https://github.com/anatse/eap)
- [Demo installation and packaging](https://github.com/anatse/eap/blob/main/DEMO.md)
- [Установка на русском](https://github.com/anatse/eap/blob/main/docs/ru/demo-install.md)
- [Engineering workflow](https://github.com/anatse/eap/blob/main/docs/agent-delivery.md)
- [Business Source License 1.1](https://github.com/anatse/eap/blob/main/LICENSE) — source-available, non-production use under the license; production requires separate licensing.
