# Enterprise Git Platform

A Rust-native, enterprise-grade git hosting platform — Gitea/Bitbucket-class
functionality, built with clustering, pluggable storage backends, pluggable
identity providers, and CI/CD as first-class, decoupled concerns from day one.

This is a two-person project: a human architect/product owner and an AI
author who writes and maintains the code across many sessions, including
cold-start ones with no memory of prior work. The documents below exist to
make that work.

## Start here

| Doc | What it's for |
|---|---|
| [`openspec/project.md`](openspec/project.md) | **Единый вход.** Карта: что принято, что в работе, в каком порядке, какие решения ждут человека. |
| [`openspec/specs/agent-working-agreement/spec.md`](openspec/specs/agent-working-agreement/spec.md) | **Правила работы в нормативной форме** (REQ-AWA-001…010) — доступны агентам через MCP. |
| [`openspec/self-ident.md`](openspec/self-ident.md) | **Read this first, every session.** Role, session bootstrap order, model-selection guide. |
| [`openspec/IMPLEMENTATION_PRINCIPLES.md`](openspec/IMPLEMENTATION_PRINCIPLES.md) | The working rulebook: target stack from day 0, vertical slices, light DoD, how tasks/context are tracked. |
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | The target architecture — the compass. C4 levels, component design, technology choices, decision records (e.g. the git-engine two-layer split in §6). |
| [`DELIVERY_PLAN.md`](DELIVERY_PLAN.md) | The phase map (0 through 7) at a high level. |
| [`tasks/`](tasks/) | Where the real work is tracked: one `phase-<n>-<name>.md` (task table) + `phase-<n>-context.md` (append-only decisions/gotchas log) per phase, detailed just before that phase starts. |
| [`docs/ru/`](docs/ru/) | Russian-language business docs: verified feature inventory, product-vision one-pager, board presentation. |
| [`presentation/`](presentation/) | **Презентации «Среда автономной разработки»** (HTML, открываются в браузере): [`one-pager.html`](presentation/one-pager.html) — два слайда для топ-менеджмента и четыре слайда со скриншотами продукта (`presentation/screens/`); [`landing.html`](presentation/landing.html) — рекламная страница; [`index.html`](presentation/index.html) — подробный дек на 7 слайдов со статусом и результатами пилота. |

## Current status

**Phases 0 through 4 are done.** Phase 7's agent substrate and the bounded
Phase 9 specification-traceability slices are implemented and verified on the
live Minikube-backed stand; follow-up work remains explicitly listed in
`tasks/improve-gpt.md`.

- **Phase 0** — the walking spine: `git clone`/`git push` over Smart HTTP, Keycloak JWT auth, a Postgres-backed repo-creation API, push events on Redpanda.
- **Phase 1** — enterprise core: hierarchical orgs + casbin RBAC/ABAC, PAT/SSH auth, branch protection, forks, pluggable `BlobStore`/`SecretStore`, webhooks with HMAC signing and a bounded-retry DLQ, full audit trail.
- **Phase 2** — review & external CI/CD: merge requests, diff/CODEOWNERS review, commit comments + task-tracker linking, check runs, a real Merge Gate, Jenkins/ArgoCD reference integrations.
- **Phase 3** — scale-out: multi-node ref-CAS load testing, `BlobStore` swappability proven, shared-FS validation, commit search (tantivy), pull mirrors, cluster membership, distributed tracing to OpenObserve.
- **Phase 4** — advanced enterprise: a real `wasmtime` WASM plugin host wired into webhook payload transforms, partial clone/promisor remote, Kata Containers `runtimeClass` readiness (design artifacts in [`k8s/`](k8s/); cluster validation explicitly deferred — no k8s tooling in this sandbox).
- **Phase 7** (done) — code intelligence & agent substrate: an MCP server ([`crates/agentgw`](crates/agentgw)) exposing thirteen typed tools — repo browse/search (keyword and semantic), propose-a-change + open-MR (structurally propose-not-merge), an agent-activity ledger, a real `rust-analyzer`/SCIP code-intelligence graph, a rationale graph answering "why does this commit look like this", a real local-ONNX semantic index over commit messages (all in [`crates/intelligence`](crates/intelligence)), and a real ephemeral Kubernetes sandbox that checks out and validates a proposed change before an MR opens — over the exact same casbin ACLs the REST API enforces. See "Trying out the Agent Gateway (MCP)" below.
- **Phase 9** (bounded slices 9a–9g done) — OpenSpec is projected into stable requirements and System-level changes; changes can span repositories with immutable baselines, coordinated agent workspaces, task adoption, traceability to commits/MRs, advisory drift checks, and ACL-aware impact analysis. The live multi-agent evidence is kept under [`demo/evidence/`](demo/evidence/).

The **web UI** (React + Tailwind + shadcn/ui) covers login, repo browse with syntax highlighting, commit history/blame, the org/admin console, full MR review (diff, inline comments, approvals), check-run status, code search, mirror/cluster dashboards, SSH key management, and repo forking — driven end-to-end against the real backend, never a mock (`web/e2e/`).

Every phase's real task-by-task record — including the bugs found and fixed along the way — lives in [`tasks/`](tasks/): one `phase-<n>-*.md` (task table) plus `phase-<n>-context.md` (append-only decision log) per phase.

## Running the dev stack

Real infrastructure from day 0 — Postgres, Redpanda (Kafka protocol),
Keycloak, MinIO, Vault (dev-mode KMS), OpenObserve (OTLP traces/logs) —
via Docker or Podman compose:

```bash
docker compose up -d                    # or: podman compose up -d
docker compose ps                       # wait for every service to report healthy
./scripts/migrate.sh                    # applies db/changelogs/ via Liquibase -- re-run after pulling new migrations, safe/idempotent
./scripts/init-minio-bucket.sh          # P1-9: bucket the BlobStore contract tests need
./scripts/setup-shared-fs-mount.sh      # P1-10: real network-transported FS the RepositoryStorage/multi-node tests need
./scripts/init-vault-transit.sh         # P1-11: Transit engine + KEK the SecretStore contract tests need
cargo test --workspace                  # drives the real git/curl/Kafka clients
cargo run --bin server                  # starts the server (default: 0.0.0.0:8080, plain HTTP)
```

The three setup scripts (after `migrate.sh`) are required, not optional — the P1-9/P1-10/P1-11 tests they provision for deliberately `assert!` rather than silently skip when the resource is missing (a silently-skipped test would be a green suite that proved nothing), so `cargo test --workspace` hard-fails without them. `./scripts/setup-shared-fs-mount.sh --stop` tears the mount down.

**Also required for a fully green suite, since 7F**: a reachable Kubernetes cluster (`KUBECONFIG`/`~/.kube/config`) — `crates/agentgw`'s `validate_proposed_change` test drives a real `Job` against it, the same "assert, don't silently skip" stance as the three scripts above. `k8s/dev-stack/` stands up a real one on this project's own dev machine (see that directory's own README); a real Keycloak testcontainer (`DOCKER_HOST=unix:///run/user/<uid>/podman/podman.sock` on this project's own Podman dev box) is the other real, hard test dependency, for `crates/auth`'s own key-rotation test.

Alternatively, `./demo/run-demo.sh up` brings up an equivalent stand (reusing an already-running root stack on the same ports if there is one) and starts a real `--release` server against it — `./demo/run-demo.sh down` tears it down. Its own data lives under `demo/data/`, isolated from the root stack.

A third option, real (not aspirational): [`k8s/dev-stack/`](k8s/dev-stack/) runs the identical seven services as real Kubernetes pods on a real cluster instead of `podman-compose` — useful if you're also validating the Kata Containers `RuntimeClass` (`k8s/kata-runtimeclass.yaml`, see that directory's own README for what's proven versus still open) and want everything on one real control plane. `hostNetwork: true` throughout, so it's a drop-in replacement on the same ports — no code or script changes needed either way.

**Just want to try it, not develop against it?** See [`DEMO.md`](DEMO.md) — a self-contained, one-command Docker Compose bundle (`docker-compose.demo.yml`) that packages the application itself as two real container images and pre-seeds an org and two repositories, distinct from the contributor stack above (where the app runs from source via `cargo run`).

**Optional env vars** (`APP_`-prefixed, layered over the defaults in `apps/server/src/config.rs`):

| Var | Effect |
|---|---|
| `APP_TLS_ENABLED=true` | Serves HTTPS natively (self-signed cert, generated once and reused across restarts) instead of plain HTTP — needed for the web UI's OAuth PKCE flow in most browsers. |
| `APP_OTLP_ENDPOINT=http://127.0.0.1:5081` | Exports real traces + logs to OpenObserve over OTLP/gRPC. **Off by default** — without it, telemetry stays stdout-JSON-only and nothing reaches OpenObserve's UI (`http://127.0.0.1:5080`, `admin@platform.dev` / `Platform-Dev-Obs1!`), even though the container is running. If you don't see recent data there, this is almost always why. |
| `APP_GIT_CLONE_BASE_URL=http://127.0.0.1:8080` | The address `validate_proposed_change`'s own ephemeral k8s Job clones from (7F). Only ever needs changing in a real multi-node deployment where the Job's own pod can't reach this default. |
| `APP_KATA_RUNTIME_CLASS=kata-qemu` | Requests real Kata isolation for `validate_proposed_change`'s own Job (7F, `k8s/kata-runtimeclass.yaml`). **Unset by default** — most deployments won't have done the real, sudo-gated P4-4 Kata install; the Job falls back to the cluster's plain `runc` handler until this is set. |
| `APP_REGION_ROLE=read_replica` | Phase 5 (P5-4, geo-replication). `primary` by default (every existing deployment is unaffected). A `read_replica` node serves reads from its own local state and transparently reverse-proxies every write to `APP_PRIMARY_BASE_URL` — see `tasks/phase-5-geo-replication.md`. |
| `APP_PRIMARY_BASE_URL=http://region-a.internal:8080` | Required when `APP_REGION_ROLE=read_replica` — the real write region's own reachable base URL. Refused at startup (a loud panic, not a silent fallback) if set without `read_replica`'s counterpart missing. |
| `APP_TOKIO_WORKER_THREADS=16` | Caps the async worker pool instead of implicitly creating one worker per host CPU. Raise it for a measured high-throughput deployment; the default is capped at 16. |
| `APP_INDEX_BACKFILL_CONCURRENCY=1` | Maximum concurrent cold-start index replays. The default serializes code/semantic replays so their temporary Git, Tantivy and embedding memory does not multiply. |
| `APP_INTELLIGENCE_BACKFILL_ENABLED=false` | Skips historical semantic replay at startup while keeping semantic consumers and on-demand search available. Useful for a memory-constrained node; new events are still indexed. |
| `APP_EMBEDDING_INTRA_THREADS=4` | Caps ONNX Runtime threads inside embedding inference. `fastembed` otherwise uses every host CPU; raise only after measuring the node's memory and CPU headroom. |
| `APP_EMBEDDING_BATCH_SIZE=1` | Caps texts per ONNX inference batch. Small batches prevent dynamic input shapes from retaining large ONNX memory patterns; raise for throughput only after a soak test. |

The release binary uses jemalloc. For a deployment with bursty indexing, set its
standard `MALLOC_CONF` environment variable (for example,
`background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:1000,narenas:16`)
through the deployment manifest rather than changing source code. This makes
allocator retention an operator-level memory policy.

## Building & checking your changes

`make help` lists every target — `check`/`build`/`lint`/`test`/`web-build`/`web-lint`, plus two composite gates:

- `make pr` — the fast PR gate (check + lint + web-lint + web-build). No external infra needed; this is what CI runs on every push.
- `make ci` — `pr` plus the real test suite (`cargo test --workspace`), which needs the dev-stack above actually reachable.

`build.sh` is the real CI hook: the Jenkins reference integration (P2-11, `demo/JENKINS_RUNBOOK.md`, `demo/jenkins/Jenkinsfile.example`) already looks for it at the repo root and runs it, real exit code deciding the reported check-run — no Jenkinsfile changes needed to wire a real PR-build job for this repo itself. It bootstraps a Rust toolchain via `rustup` on a from-scratch agent, so `make pr` itself needs nothing pre-installed beyond `make` and Node (for the web/ half).

## Trying out webhook delivery (P1-14)

`scripts/webhook-receiver-example.py` is a minimal reference receiver — it
verifies the `X-Hub-Signature-256: sha256=<hex>` HMAC signature every
delivery carries (the same header GitHub/GitLab use) before trusting the
body, which is the one thing a real Jenkins/ArgoCD/custom receiver must
also do:

```bash
python3 scripts/webhook-receiver-example.py my-webhook-secret 9000  # starts listening on :9000

curl -X POST http://127.0.0.1:8080/repos/<repo-id>/webhooks \
  -H "Authorization: Bearer <token>" -H "content-type: application/json" \
  -d '{"url": "http://127.0.0.1:9000/webhook", "secret": "my-webhook-secret"}'

git push   # the receiver prints "verified delivery: {...}"
```

`GET /repos/<repo-id>/webhooks/<webhook-id>/deliveries` is the admin-visible
delivery log — `status` moves `pending` → `delivered`, or `pending` →
`dead_lettered` once the bounded retry (P1-12's `dlq::run_with_dlq`) gives up.

## Trying out the Agent Gateway (MCP)

`crates/agentgw` mounts a real [Model Context Protocol](https://modelcontextprotocol.io/)
server at `POST /mcp` (Streamable HTTP transport) — any MCP-speaking agent
consumes the platform through typed tools instead of scraping HTML or a
reverse-engineered REST client. Every tool call re-checks the caller's real
casbin grant per resource, the same ACL the REST API enforces — an agent
never sees more than the identity behind its token could see anywhere else.

Authenticate with a PAT as a plain `Authorization: Bearer <token>` header
(not the `Basic git:<token>` shape the git-over-HTTPS routes use). An
`agent`-kind token works the same as a `human`-kind one for reading —
`kind` exists so a future admin surface can tell them apart, not as a
second permission tier yet:

```bash
curl -X POST http://127.0.0.1:8080/pats \
  -H "Authorization: Bearer <your JWT>" -H "content-type: application/json" \
  -d '{"name": "my-agent"}'
# -> {"id": "...", "token": "pat_..."}

# One real MCP session: initialize, then call a tool with the session id
# the response's Mcp-Session-Id header carries.
curl -i -X POST http://127.0.0.1:8080/mcp \
  -H "content-type: application/json" -H "accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"demo","version":"0"}}}'

curl -X POST http://127.0.0.1:8080/mcp \
  -H "content-type: application/json" -H "accept: application/json, text/event-stream" \
  -H "mcp-session-id: <id from the header above>" -H "authorization: Bearer pat_..." \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_repositories","arguments":{}}}'
```

Agent Gateway tools today, in seven groups:

- **Browse & search** (`Action::Read`) — `list_repositories`, `get_repo_tree`,
  `get_file_content`, `search_commits` (full-text over commit
  messages/authors, ACL-filtered per hit, same as the REST route).
- **Propose a change** — `propose_file_change` (`Action::Write`, the same
  as `git push`) commits one file change onto a **brand-new branch
  only**: it structurally can never touch an existing ref, protected or
  not, so `ARCHITECTURE.md`'s "propose-not-merge" default holds by
  construction, not by a check that could be bypassed. `open_merge_request`
  (`Action::Read`) takes that branch and opens a real MR from it,
  defaulting `is_draft` to `true` (the REST API itself defaults to
  `false`) — not cosmetic: a draft MR is unmergeable at the database
  level until a human calls `mark_ready`, so an agent-opened MR can't be
  merged by accident regardless of who else touches it later.
- **Provenance** (7E) — every successful `propose_file_change`/
  `open_merge_request` call records who (real PAT subject +
  `human`/`agent` kind), what, and which resource in `agent_provenance`;
  `list_agent_activity` reads it back, ACL-filtered. Outcome tracking
  (merged/reverted/closed) exists in the schema but isn't wired to
  anything yet.
- **Specification traceability** (9E) — `get_change_trace` reconstructs a
  System change from its requirement deltas through each readable repository,
  adopted agent task, server-confirmed commit and Merge Request. Unlinked
  historical activity stays visible without a guessed specification origin.
- **Code intelligence** (7B) — `index_repository` runs a real
  `rust-analyzer scip` index over a real checkout of a repo (on-demand,
  not automatic per push) and stores it; `find_code_references` queries
  it by an exact SCIP symbol string or a plain name (e.g. `"GitBackend"`,
  matched against a defining occurrence's display name), returning real
  definitions and references with file/line ranges.
- **Rationale graph** (7D) — `explain_commit` answers "why does this
  commit look like this": its own decision records, the MR it was
  merged through (only ever resolved when the commit *is* itself a real
  merge commit — `merge_request.merge_commit_oid` is the only persisted
  commit→MR link this schema has, a real, named scope limit), that MR's
  reviews and its own decision records, and linked task references, all
  in one call. `record_decision` (`Action::Read`, the same standing
  `submit_review`/`open_merge_request` already have) attaches a "why" —
  a title/body — to a commit sha, an MR, or both.
- **Semantic search** (7C/GPT-10a/10b) — `semantic_search_commits` embeds a
  natural-language query with a real local ONNX model (`fastembed`,
  `intfloat/multilingual-e5-small`, no external API key, no network call once
  cached) and finds real nearest neighbors over indexed commit messages
  via pgvector — matches by meaning ("a user cannot sign into their
  account" finds a commit about expired session tokens), not keywords,
  the semantic counterpart to `search_commits`'s full-text search over
  the identical corpus. `semantic_search_files` extends the same model to
  current text files and returns the indexed blob SHA, so an agent can inspect
  exactly the version it found. `semantic_search_merge_requests` searches
  review context (title and description) and returns the indexed source SHA,
  so an agent can find related work before proposing another change.
  `semantic_search_specifications` searches the projected OpenSpec
  requirements and returns their stable requirement key and projection SHA,
  so a semantic match remains traceable to the specification.
  `semantic_search_architecture` finds the owning architecture boundary or
  component and returns its stable element ID, kind and architecture source
  SHA. `semantic_search_decisions` finds ADR-like rationale and returns its
  title, body, author kind and commit/MR links. All six tools are
  single-repository and ACL-gated.
- **Ephemeral validation sandbox** (7F) — `validate_proposed_change`
  checks out a real ref inside a real, short-lived Kubernetes `Job`
  (Kata-isolated when the deployment has `APP_KATA_RUNTIME_CLASS`
  configured — most won't, since it needs the real, sudo-gated P4-4
  install) and runs a real caller-supplied command, e.g. `cargo build`,
  returning pass/fail plus logs — an agent gets to see a proposed change
  actually compile/pass before opening the MR, `ARCHITECTURE.md`'s own
  "it touches nothing shared" framing. The Job's own container clones
  over a fresh, minutes-lived credential minted (and revoked) for that
  one call, never the caller's own longer-lived PAT.

Diff, blame, review-read tools, and any way to self-merge are real,
named follow-up, not built yet.

## License

[Business Source License 1.1](LICENSE) — no production use is granted
(Additional Use Grant: None); non-production testing, evaluation, and
development are free. Converts to Apache-2.0 on the Change Date
(2030-09-04). The same license shape MariaDB, Sentry, and CockroachDB
ship under. Contact the copyright holder for a production license.
