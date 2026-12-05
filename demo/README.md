# Demo stand

Runs the real `server` binary against the real target infra (Postgres,
Redpanda, Keycloak, MinIO, Vault, Jenkins), and exercises the platform's
own scenarios over genuine HTTP + `git`, not the Rust test harness's
testcontainers. This is the "run it for real and check it" verification
level above `cargo test`.

## Usage

```sh
./demo/run-demo.sh up      # infra + migrations/init + build + start the server
./demo/run-all-scenarios.sh  # every scenario below, in order, one consolidated PASS/FAIL summary
./demo/scenario.sh          # P1: admin journey, prints PASS/FAIL per step
./demo/scenario_mr.sh       # P2-4: Merge Request lifecycle, same shape
./demo/scenario_reviews.sh  # P2-5: reviews + CODEOWNERS routing, same shape
./demo/scenario_indexer.sh  # P2-6: commit/branch indexer, checked via Postgres (no REST route)
./demo/scenario_check_runs.sh  # P2-8: Check Run API, a PAT-authenticated CI-bot caller
./demo/scenario_merge_gate.sh  # P2-9: Merge Gate, approvals + checks actually blocking/unblocking
./demo/scenario_task_reference.sh  # P2-7: commit comments + task-reference extraction against a real reference-tracker double
./demo/scenario_orgs_and_webhooks.sh  # org tree navigation (GET/PATCH/descendants/ancestors/move) + webhook admin CRUD/delivery log
./demo/scenario_ssh.sh      # P3-6: SSH git transport, driven by the real ssh/ssh-keygen CLI against the real SSH listener
./demo/scenario_jenkins.sh  # P2-11: the full Jenkins reference integration, against a real Jenkins instance
./demo/scenario_argocd.sh   # P2-12: the ArgoCD reference integration, against a real reference double (no k8s cluster in this sandbox)
./demo/run-agent-demo.sh    # partner showcase: real MCP -> scoped grant -> OpenSpec -> proposal/MR -> k8s check -> screenshots
./demo/scenario_phase9f_traceability.sh  # Phase 9f: clean traceability check + structural-drift finding + JSON/screenshots
./demo/scenario_phase9_multirepo.sh  # Phase 9/9b-5/9g: three pull mirrors -> OpenSpec -> REST/MCP impact + ACL proof
./demo/run-demo.sh down     # stop the server (tears down infra too, unless reused)
```

## Playwright validation image

Основной validation image строится из `Dockerfile.validation`: он содержит
Rust toolchain, Node 22 и системные зависимости Chromium, потому что один
validation job исполняет весь repository task graph в одном образе.
`mcr.microsoft.com/playwright:v1.62.1-noble` нужен только для изолированного
запуска web-задачи. Для такого запуска managed validation server должен
разрешать этот образ. Скрипт добавит его в
`APP_VALIDATION_IMAGE_ALLOWLIST` указанной runtime-копии и сохранит резервную
копию `run-platform.sh`. Он не запускает и не перезапускает сервер:

```sh
sh /path/to/EnterpriseGitPlatform/demo/allow-playwright-validation-image.sh \
  /path/to/enterprise-git-platform-runtime/enterprise-git-platform
```

После этого из runtime-копии запустите сервер обычной командой:

```sh
sh ./run-platform.sh up
```

## Image registry of the stand

The stand has its own OCI registry (`distribution`), so the images of the stand -- the validation image and the worker images -- are pulled
from a registry the way they are in production, not imported into the node's containerd. Nothing in the platform knows its address: it is an
ordinary registry in the model catalog of the stand's organization (`agent-images-and-run-journal` D3, REQ-ARI-002).

```sh
./demo/stand-registry.sh up         # the registry on the local cluster (k8s/dev-stack/registry.yaml), port 5000 on the host
./demo/stand-registry.sh push       # push rust-validation and the worker image into it
PLATFORM_TOKEN=<administrator's PAT> ORG_ID=<organization of the stand> ./demo/stand-registry.sh register
./demo/stand-registry.sh status     # what the registry holds
```

The address, the slug of the registry in the catalog, the platform URL and the list of images are settings in `stand-registry.env`. The
`podman compose` stand has the same registry as the `registry` service of `docker-compose.yml` (port `DEMO_REGISTRY_PORT`, 5000 by default).

**Nodes.** The cluster here is a single node on this machine, so the node's containerd reaches the registry as `localhost:5000`; containerd
treats `localhost` as a registry that may speak plain HTTP, and no node configuration is needed. For a registry on another host, or for a
cluster with more nodes, each node needs a `hosts.toml` for it (containerd `config_path`), for example
`/etc/containerd/certs.d/<host:port>/hosts.toml` with `server = "http://<host:port>"` and a `[host."http://<host:port>"]` table with
`capabilities = ["pull", "resolve"]`. `register` creates the registry in the catalog and registers each image by its tag: the platform resolves
the tag to a digest and checks it with the registry, so the profiles run the digest.

**Pitfall: do not pull a stand image from the registry by hand.** The stand still runs some images from the node's containerd under their
local names (`localhost/enterprise-git-platform/...`, `imagePullPolicy: Never`). If the kubelet itself pulls the same image through the
registry name (`localhost:5000/agents/...`, for example from a test Pod), it records the pull against that name
(`/var/lib/kubelet/image_manager/pulled/`), and a Pod that asks for the image by its local name with `Never` is then refused with
`ErrImageNeverPull` -- even though the image is on the node. Proving that a Job pulls from the registry is therefore done with an image that
no Pod uses by a local name, or the two records are removed and the kubelet restarted afterwards. Pushing to the registry (`push`) does not
touch the kubelet and is safe.

## Agent-Ready partner showcase

Product materials:

- [`../agent-scebnario.md`](../agent-scebnario.md) — зафиксированный сценарий и результат последнего прогона;
- [`../agent-scenario-errors.md`](../agent-scenario-errors.md) — ошибки, найденные во время реального прогона;
- [`../tasks/phase-9f-errors.md`](../tasks/phase-9f-errors.md) — ошибки и ограничения структурной проверки traceability;
- [`agent-product-presentation.html`](agent-product-presentation.html) — презентация для показа в браузере;
- [`../docs/ru/product-presentation.md`](../docs/ru/product-presentation.md) — редактируемая Markdown-версия.

`run-agent-demo.sh` is the reproducible evidence run for the agent-ready demo.

The demo launcher uses an explicit MCP traffic profile so parallel agents do
not spend the production safety quota: `APP_MCP_RATE_LIMIT_BURST=100` and
`APP_MCP_RATE_LIMIT_REFILL_PER_SEC=1` unless overridden by the environment.
Production keeps the conservative defaults (`30` and `0.02`) from
`AppConfig`; set these variables deliberately for a pilot's measured traffic
profile rather than changing source code.
It also starts the release server with `APP_TOKIO_WORKER_THREADS=16`,
`APP_EMBEDDING_INTRA_THREADS=4`, `APP_EMBEDDING_BATCH_SIZE=1`,
`APP_INDEX_BACKFILL_CONCURRENCY=1`, and a bounded-decay `MALLOC_CONF` unless
those variables are explicitly overridden. This keeps the demo's large
high-core development host from reserving an unnecessary worker pool and
prevents concurrent historical replays and dynamic ONNX batches from
multiplying transient memory.
It creates an isolated organization and repository, pushes the tracked fixture
from `demo/fixtures/agent-showcase/`, mints three repo/path/tool-scoped agent
grants, then drives the real Streamable HTTP MCP endpoint. Agent 1 reads the
OpenSpec requirement, searches commits semantically, indexes Rust code, creates
a two-file atomic proposal, validates the exact commit in a real Kubernetes Job,
opens a draft parent MR, and records an agent review. Agents 2 and 3 get their
own grants and MCP sessions, read Agent 1's diff, and work **in parallel**:
each creates an incremental commit on a separate branch, validates it, and opens
its own draft **stacked MR** on the same parent. The operator then merges the
parent MR; the script verifies that both open child MRs are automatically
retargeted from the parent branch to `main`. Finally all three grants are
revoked and the next MCP call from each agent is rejected.

The run writes a token-free `manifest.json`, machine-readable MCP responses,
`result.json`, `run.log`, and nine PNG screenshots into a timestamped folder
under `demo/evidence/`. Three of the screenshots are dedicated to the parallel
stack: one for Agent 2, one for Agent 3, and one for the parent after merge with
both children. `agent-two-before-parent-merge.json`,
`agent-three-before-parent-merge.json`, `32-agent-two-after-parent-merge.json`
and `33-agent-three-after-parent-merge.json` are the machine-readable before/after
proof of the two target-branch transitions. `30-parallel-agent-run.json` records
the overlapping execution windows.

```sh
./demo/run-demo.sh up
./demo/run-agent-demo.sh
```

### Real external harness adapter

`run-external-agent.sh` is the integration point for a real Codex or Claude
Code process. It creates an Agent Run from the supplied OpenSpec task, starts it,
creates an immutable Context Pack, gives Claude a temporary MCP configuration
with the run-scoped grant, passes an optional review/CI feedback file, and
records the final run state. By default it uses a stdio bridge, which proxies
the typed MCP calls to the platform's Streamable HTTP endpoint; set
`AGENT_MCP_TRANSPORT=http` for a client with reliable remote-tool discovery.
The prompt is an input file; the adapter contains no repository-specific
solution or pre-authored file payloads.

The adapter is intentionally separate from `scenario_agent_showcase.sh`: the
showcase remains deterministic evidence for the platform primitives, while
this command proves that an external model can consume those primitives.

```sh
AGENT_COORDINATOR_TOKEN="$TOKEN" \
AGENT_REPO_ID="$REPO_ID" AGENT_SYSTEM_ID="$SYSTEM_ID" \
AGENT_SPEC_CHANGE_ID="$SPEC_CHANGE_ID" \
AGENT_REPOSITORY_CHANGE_ID="$REPOSITORY_CHANGE_ID" AGENT_TASK_ID="$AGENT_TASK_ID" \
AGENT_PROMPT_FILE=demo/fixtures/agent-showcase/external-agent-prompt.md \
sh demo/run-external-agent.sh
```

For wiring checks without spending an external model request, set
`AGENT_DRY_RUN=true`. To resume a review cycle, provide
`AGENT_FEEDBACK_FILE=/path/to/feedback.md`; its contents are appended to the
external prompt, while the grant and all artifacts remain run-scoped. The
default harness is Codex CLI; set `AGENT_HARNESS=claude` to use Claude Code.
Selecting another provider is an explicit adapter extension, not an assumption
hidden in the demo. For this stand's
self-signed certificate only, set `AGENT_ALLOW_INSECURE_TLS=true`; production
must use a trusted certificate and leave it unset.

`run-agent-demo.sh` starts with `preflight-agent-demo.sh` and saves its
result as `preflight.log` in the evidence directory. The preflight checks the
API URL/health, required CLI tools, Liquibase changelog, validation image
allowlist, clone URL, and (when available) a Ready Kubernetes node plus a
running CNI pod. Kubernetes is a warning when the showcase is allowed to
skip validation; set `AGENT_REQUIRE_KUBERNETES=true` to make that check
blocking.

The default fixture is intentionally small and deterministic. The successful
check proves the current implemented foundation: OpenSpec is imported and
shown, semantic retrieval can locate requirements, architecture boundaries,
Merge Requests and ADR-like rationale, while the implementation proposal is
produced by the agent gateway.
The platform does not yet claim a complete autonomous OpenSpec-to-code planner;
that remains a separately tracked roadmap item.

The Phase 9f scenario is separate from the larger showcase. It runs the real
9e agent flow first, then pushes a normal follow-up commit and verifies a clean
`spec/traceability` check. Finally it rewrites the open review branch from
`main`; the old agent artifact is no longer an ancestor, and the new check
records `artifact_commit_not_reachable`. JSON responses and screenshots are
stored in the supplied `AGENT_ARTIFACT_DIR`.

`run-demo.sh up` first checks whether an equivalent stack is already
listening on the expected ports (5432/9092/8081/9000/8200 — the same ones
`docker-compose.yml` at the repo root uses, since `apps/server`'s own
`AppConfig::default()` is built to match them). If so, it reuses that
stack instead of trying to start `demo/docker-compose.yml` (which would
just fail on port conflicts) — and `down` correspondingly leaves a reused
stack running rather than stopping infra this script didn't start.

`docker-compose.yml` in this directory is a self-contained copy of the
root target stack, for a machine where nothing is running yet.

`run-all-scenarios.sh` runs every scenario below against one already-up
demo stand, in a fixed order (`scenario.sh`'s basic admin journey first,
so a broken fundamental fails fast instead of burning time on nine
scenarios likely to fail for the same root cause), and prints one
consolidated PASS/FAIL summary at the end — the whole-system check to
run before calling a phase done, not just `cargo test --workspace`.

## What `scenario.sh` checks

The same story `apps/server/src/main.rs`'s own
`admin_journey_provision_org_onboard_protect_fork_and_audit` integration
test proves, run here as an external black-box client instead:

1. A real Keycloak-signed JWT (client_credentials grant).
2. Provisioning a root org (auto-grants the creator `Owner`).
3. A repository inside it.
4. Branch protection locking `main` against direct pushes.
5. Onboarding a second identity ("alice", role `developer`) via a role
   binding. She has no real Keycloak user, so her PAT is minted with
   `cargo run -p xtask -- seed-pat` — the real `auth::pat::create` code
   path, not a hand-rolled credential.
6. Alice clones over real HTTP with her PAT.
7. Alice's direct push to the protected `main` is rejected.
8. The owner's (admin) push to the same branch succeeds.
9. Forking the repo.
10. The owner's push shows up in the real audit log (async: outbox relay
    → Kafka → the audit consumer — `scenario.sh` polls for it).

## What `scenario_mr.sh` checks

P2-4's Merge Request lifecycle, over real HTTP against the real server:

1. A repository, and a `main`/`feature` branch pair pushed straight to
   the bare repo over local `git` (never through our HTTP route — the
   fixture doesn't depend on the thing under test).
2. Opening a draft MR (`POST /repos/{id}/merge-requests`).
3. Merging a draft is rejected with a real `409`.
4. `mark-ready` clears the draft flag; the merge then succeeds
   (`POST .../merge`) — status `200`, a real `merge_commit_oid`.
5. Checked against real `git` on the bare repo, not just the JSON
   response: `refs/heads/main` really moved to the merge commit, the
   commit really has two parents, the feature branch's content is really
   in the tree.
6. The `outbox` and `ref` (REF read-model) Postgres rows the merge should
   have produced, queried directly — proving the merge went through the
   same durability/read-model pipeline a real `git push` uses, not a
   parallel one.
7. A merged MR is terminal: closing it afterward is rejected with `409`.

## What `scenario_reviews.sh` checks

P2-5's reviewer tracking + CODEOWNERS routing, over real HTTP:

1. A real `CODEOWNERS` file committed to `main` (`* @global-owner`,
   `/docs/ @doc-team`), and a feature branch touching both a `/docs/`
   path and a path only the global fallback covers.
2. `GET .../codeowners` routes the *real* diff (P2-3's `diff_tree`)
   through the *real* committed file (read via `GitBackend::
   read_blob_at_path`) — `docs/guide.md` → `@doc-team` (the more
   specific rule), `src_change.rs` → `@global-owner` (the fallback).
3. Submitting a review, then changing it: the resubmission updates the
   same row (same `id`) rather than creating a second one.
4. `GET .../reviews` shows exactly one row, reflecting the latest state.

## What `scenario_indexer.sh` checks

P2-6's commit/branch indexer — no REST route (this task's own DoD stops
at the read-model itself), so this pushes two real commits over real
Smart HTTP and then queries `commit_index`/`branch_metadata` in Postgres
directly:

1. Two real commits pushed to `main`.
2. Polls `commit_index` for the second commit — **on a long-running dev
   box, this can take a few minutes**, not because indexing is slow, but
   because `indexer::spawn_consumer`'s consumer group is fresh and
   `auto.offset.reset=earliest` (the correct choice for a real
   deployment — a freshly started indexer must backfill full history).
   It has to work through every `RepositoryUpdated` this session's other
   demo/test runs ever published before reaching the new one — confirmed
   live, once: 285 historical messages correctly retried and
   dead-lettered (their repos' temp directories long gone), zero panics,
   before the fresh commit landed.
3. Both commits indexed, with the real parent link between them.
4. `refs/heads/main` recorded as the real default branch (`resolve_head`,
   not a hardcoded flag).

## What `scenario_check_runs.sh` checks

P2-8's Check Run API, reported by a real PAT-authenticated caller (a
`jenkins-bot` PAT minted via `xtask seed-pat`, standing in for a real CI
system — `ARCHITECTURE.md` §4.2a: "access for CI/CD is just another
identity-path credential"):

1. A real commit, pushed for real.
2. `jenkins-bot` reports a `queued` check (`POST`).
3. The build finishes: `PATCH` the *same* route to `completed`/`failure`
   with real `details_json` and a file/line annotation — updates the
   same check (`id` unchanged), not a duplicate.
4. A second, independent check (`argocd/deploy`) on the same commit.
5. `GET` lists both.
6. `completed` with no `conclusion` is rejected with a real `400`.

## What `scenario_merge_gate.sh` checks

P2-9's Merge Gate — both real dimensions actually blocking, then
actually unblocking, the same real merge attempt:

1. An org-scoped repo (branch protection needs an org) with a real
   `branch-protection` rule requiring 1 approval.
2. An MR is opened; merging it is blocked (`409`, reason names
   approvals) with zero reviews submitted.
3. One real approval is submitted.
4. Still blocked (`409`, reason names the check this time) — a real
   `ci/build` check reported as `failure` on the MR's source-branch tip.
5. The check is re-reported as `success`; the merge now succeeds
   (`200`), a real merge commit is produced, and `refs/heads/main` on
   the bare repo actually moved to it.

## What `scenario_task_reference.sh` checks

P2-7's commit comments + task-reference extraction, against a real
reference `TaskTrackerConnector` double
(`scripts/task-tracker-reference-server.py`, started by the scenario
itself on `:9300` — `apps/server::config`'s own default
`APP_TASK_TRACKER_URL`) seeded with a known issue:

1. An org, and a `task_reference_pattern` for it (a jira-style project
   key regex) — and a malformed pattern rejected at creation time.
2. A repository inside that org, with a commit referencing `ACME-123`
   pushed over real Smart HTTP to the real default branch (**must** go
   through the HTTP route, not straight to `disk_path` — only a push
   through there runs the real `post-receive` hook that publishes
   `RepositoryUpdated`, which is what the indexer's extraction step
   actually reacts to).
3. Polls `task_reference` in Postgres for the extracted row with a real
   `resolved_title` — the indexer's `extract_and_resolve_task_references`
   step really called `resolve()` against the double over real HTTP.
4. Queries the double's *own* state directly (not the server's claim) to
   confirm `transition()` really flipped the issue to `Done`, since the
   commit landed on the real default branch.
5. `GET /repos/{id}/commits/{sha}/task-references` shows the same
   resolved reference over the real REST route.
6. A general and an inline commit comment, round-tripped over real HTTP;
   a half-specified inline location (`line` with no `file_path`)
   rejected with a real `400`.
7. Deleting the pattern, confirmed gone.

**On a long-running dev box, step 3 can be slow the first time, for the
same reason `scenario_indexer.sh`'s own note describes** —
`indexer::spawn_consumer`'s consumer group has to work through this
session's accumulated `RepositoryUpdated` backlog before reaching a
freshly published message. Once caught up, the committed consumer-group
offset means later runs in the same session don't pay that cost again.

## What `scenario_orgs_and_webhooks.sh` checks

Closes a real live-demo coverage gap: every other scenario script that
touches orgs or webhooks only ever uses them as setup infrastructure for
some other task's own check (a `POST /orgs` to get an org id, a
`POST /repos/{id}/webhooks` to register a Jenkins/ArgoCD receiver) —
none of them exercise org tree navigation or the webhook admin surface's
own CRUD/delivery-log routes as a first-class check:

1. `POST`/`GET`/`PATCH /orgs/{id}` — create a root org, fetch it, rename
   it (real slug *and* real `ltree` path both actually changed).
2. `GET /orgs/{id}/descendants` and `.../ancestors` — a child org really
   shows up in its parent's descendants and vice versa.
3. `POST /orgs/{id}/move` — re-parent the child to a second root org;
   confirms it's really gone from the old root's descendants and really
   present under the new one.
4. `POST`/`GET`/`DELETE /repos/{id}/webhooks` — register a real webhook
   pointed at a real receiver (`scripts/webhook-receiver-example.py`),
   list it, then delete it and confirm it's really gone.
5. `GET /repos/{id}/webhooks/{id}/deliveries` — a real push produces a
   real `delivered` delivery row, cross-checked against the receiver's
   own log actually verifying the real HMAC signature (not just "some
   HTTP request happened").

## What `scenario_ssh.sh` checks

P3-6's second real git transport, driven end to end by the real
`ssh`/`ssh-keygen` CLI against the actually-running server's real SSH
listener (default port 2233 — `AppConfig::ssh_bind_addr`; not the more
conventional 2222, which this sandbox's own `sshfs` shared-fs substitute
already occupies), not the Rust
test harness's in-process `russh` server:

1. `POST /ssh-keys` — register a real ed25519 keypair (Bearer-JWT-gated,
   same as `POST /pats`); the returned fingerprint is confirmed to be a
   real `SHA256:...` value the *server* derived, never something the
   client sent.
2. `GET /ssh-keys` — the registered key really appears in the caller's
   own list.
3. A real `git clone`/`git push` over `ssh://` with the registered key
   succeeds, and a completely independent second clone actually sees the
   pushed content (proves the push landed on disk, not just that the
   client reported success).
4. A second, never-registered key is rejected — the clone genuinely
   fails, not just warns.
5. `DELETE /ssh-keys/{id}` — revoking the key rejects it on the very next
   connection attempt (no cache/TTL delay), and the key still appears in
   `GET /ssh-keys` afterward (revoked, not deleted — an owner can confirm
   it's really gone rather than have it silently vanish).

## What `scenario_jenkins.sh` checks

P2-11's full reference integration, against a real Jenkins instance
(`demo/jenkins/`, provisioned via `scripts/setup-jenkins-demo.sh` — see
`demo/JENKINS_RUNBOOK.md` for what a non-demo Jenkins setup needs):

1. An org, a repo inside it, and `jenkins-bot-demo` onboarded with a real
   `developer` role binding (an org-scoped repo, unlike
   `scenario_check_runs.sh`'s org-less one, needs this).
2. Provisions the real Jenkins job (credentials, Pipeline script, one
   manual build to register its own webhook trigger) and registers the
   resulting URL as a real webhook on the repo.
3. A real push with a passing `build.sh` — polls for the real check run
   Jenkins reports back (webhook delivery → Generic Webhook Trigger →
   real HMAC verification → real clone at the exact pushed sha → real
   build → real report, all async), and checks its `context`,
   `details_json.summary`, and `target_url` are the real values, not
   placeholders.
4. A real push with a failing `build.sh` — a real `conclusion=failure`
   check run, and (P2-10, riding the same Check Run API with no
   P2-11-specific wiring) a real auto-posted failure-summary comment.
5. A forged `X-Hub-Signature-256` — confirmed rejected by reading the
   actual Jenkins build's own console log for "signature mismatch" (not
   just checking the webhook delivery's HTTP status), and confirming the
   real check-run count on the commit never grew from the forged
   attempt.

## What `scenario_argocd.sh` checks

P2-12's ArgoCD reference integration — a real HTTP double
(`scripts/argocd-reference-server.py`), not a real Kubernetes cluster or
real ArgoCD: this sandbox has no `kubectl`/`k3s`/`k3d`/`minikube`/`kind`
(checked when the task was reached, not assumed — see
`tasks/phase-2-context.md`'s P2-12 scope entry for the user's own call
between this and bootstrapping a real cluster). Same two-tier
reference-double shape as P2-7's `TaskTrackerConnector` double:

1. An org, a repo inside it, and `argocd-bot-demo` onboarded with a real
   `developer` role binding (same org-scoped-repo lesson P2-11 already
   taught).
2. Starts the real double and registers it as a real webhook on the
   repo.
3. A real push adding a syntactically valid `manifests/deployment.yaml`
   — polls for the real check run the double reports back (real HMAC
   verification → real clone at the exact pushed sha → real YAML parse
   of every `manifests/*.yaml` file, the honest stand-in for "would be
   handed to `kubectl apply`" with no cluster to apply it to → real
   report), and checks `context=argocd/sync` and that the real manifest
   filename is named in `details_json`.
4. A real push adding a syntactically broken manifest — a real
   `conclusion=failure` (the YAML genuinely fails to parse), and (P2-10,
   riding the same Check Run API, no P2-12-specific wiring) a real
   auto-posted failure-summary comment.
5. A forged `X-Hub-Signature-256` — confirmed rejected by the double's
   own log (not just an HTTP status), and confirming the real check-run
   count on the commit never grew from the forged attempt.

Logs: `demo/server.log`. Server PID: `demo/server.pid`. Repo data:
`demo/data/repos` (kept separate from the root `./data/`, so this never
touches a non-demo dev session's own state). Jenkins data lives in the
`demo_jenkins_data` volume — `podman volume rm demo_jenkins_data` for a
truly fresh instance (a stale one just keeps accumulating demo jobs,
harmlessly).
