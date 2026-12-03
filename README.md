# Enterprise Git Platform

**English · [Русский](README.ru.md)**

Enterprise Git Platform hosts Git repositories and connects OpenSpec requirements, agent work, and verification in merge requests.

## From a requirement to a verified merge request

The [session authentication example](docs/agent-delivery.md) starts with `REQ-AUTH-001`, which requires rejecting expired sessions. An agent changes the implementation, runs the configured check, and opens a merge request linked to the requirement. The reviewer can inspect the diff and the recorded check under **Builds**.

![The Builds tab of the session-expiry MR shows a successful agent/validate check](docs/images/requirement-check.png)

## Try it

- [Install the demo](DEMO.md) with Docker Compose on Linux.
- Pull the application images from [Docker Hub](https://hub.docker.com/r/anatolse/entegit).
- Read the [Russian user manual](docs/ru/manual/00-index.md), [OpenSpec capabilities](openspec/specs/), or [comparison with OpenSpec and Orca](docs/spec-workflows.md).
- See [contributing](CONTRIBUTING.md) for building and checking changes.

Distributed under the [Business Source License 1.1](LICENSE) for non-production use. The license specifies the change date and change license.
