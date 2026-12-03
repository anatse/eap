# Delivery Plan — Phases, Tasks, Metrics, DoD

**Companion to:** `ARCHITECTURE.md`
**Scope:** Decomposes the architecture's 7 phases into tasks. Phases 0–3 (the committed core path) are broken down to task level. Phases 4–6 (Advanced Enterprise, Geo-Replication, and the optional In-House Pipeline Engine) are kept as scope statements with exit criteria — their design will likely shift based on what Phases 0–3 actually teach, so detailing them now would mean planning work that gets thrown away.

---

## How to read this plan

**Sizing** is relative, not calendar time — no team size or velocity was assumed, so a week count here would be a guess dressed up as precision. Apply your own team's velocity to convert.

| Size | Rough shape |
|---|---|
| **S** | Up to ~1 person-week |
| **M** | 1–3 person-weeks |
| **L** | 3–6 person-weeks |
| **XL** | 6+ person-weeks — must be decomposed before starting. Two backbone tasks (P0-T3, P2-T1) are XL and are broken into sub-tasks below; treat their sub-tasks as the real planning unit. |

**Regression gate principle:** every phase's test suites (the ones built to satisfy that phase's task metrics) become a permanent CI regression gate for every later phase. "Full suite still green" in each phase's exit criteria means exactly that — not a formality, an actual re-run.

**Metrics with no number attached yet** (marked *"baseline in this task"*) are deliberate — some targets (permission-check latency, search freshness lag, push throughput) shouldn't be invented before the system exists to measure. The task's DoD is to *establish* the number and wire a regression alert around it, so it becomes real to track once known rather than fictional today.

**Three watch items carry the most schedule risk** (all flagged in `ARCHITECTURE.md` §6/§9), in priority order:
1. **P0-T3** — bridging gitoxide plumbing onto the filesystem-backed `RepositoryStorage` (§4.9). **XL, decomposed below.** This is the storage-physics risk `ARCHITECTURE.md` §9 ranks #1 — bigger than anything git-engine-related, because launch transport rides the `git` binary regardless (§6).
2. **P0-T2** — the git-engine decision gate. *Lower stakes now* (§6): launch transport/merge use the `git` binary, so this measures how much gitoxide plumbing can take over in-process and how fast — no outcome can stall the launch.
3. **P2-T1** — migrating three-way merge from the `git` binary onto gitoxide. **XL, decomposed below** — but a "when do we get the pure-Rust win," not a launch blocker.

**Two parallel workstreams run alongside the phases** — under-scoping either is the most likely way the schedule silently slips:
- **UI Workstream** (§ below) — a GitHub/GitLab-class UI is ~30–40% of total effort, not the two line items the first draft implied. It starts in Phase 0 and runs continuously.
- **Migration & Import Workstream** (§ below) — enterprises rarely adopt a platform they can't import into; scoped as its own epic, targeted to land around Phase 2–3.

```mermaid
flowchart LR
  P0["Phase 0\nFoundation (git only)"] --> P1["Phase 1\nEnterprise Core"]
  P1 --> P2["Phase 2\nReview & External CI/CD"]
  P2 --> P3["Phase 3\nScale-Out"]
  P3 --> P4["Phase 4 (epic)\nAdvanced Enterprise"]
  P3 --> P5["Phase 5 (epic)\nGeo-Replication"]
  P2 -.->|"only if Jenkins/ArgoCD prove insufficient"| P6["Phase 6 (epic, optional)\nIn-House Pipeline Engine"]
  P3 --> P7["Phase 7 (epic)\nCode Intelligence & Agent Substrate"]
  P7 --> P8["Phase 8 (epic)\nArchitecture Model & Conformance"]
  UI["UI Workstream (continuous, P0→)"] -.-> P0
  IMP["Migration & Import (epic, ~P2–P3)"] -.-> P2
  P2 -.->|"cheap early wins: MCP-over-REST, provenance tags"| P7
```

---

## Phase 0 — Foundation (git only)

**Objective:** Prove the single-node, git-only core is solid before any enterprise surface is added.
**Entry criteria:** Workspace repo exists; CI runner available; `ARCHITECTURE.md` approved (done).

| ID | Task | Size | Depends on | Metric | Definition of Done |
|---|---|---|---|---|---|
| P0-T1 | Workspace scaffolding + crate-boundary lint | S | — | 0 forbidden-edge violations in CI, tracked continuously | `cargo build --workspace` green; `cargo-deny`/xtask lint enforcing §4.1 forbidden edges runs in CI; crate boundaries documented |
| P0-T2 | **Git-engine decision gate** (gitoxide plumbing vs. git-binary baseline) | L | — | For each in-process operation (graph walk, diff, blame, storage-bridge reads), gitoxide result matches the `git`-binary baseline; server-transport readiness assessed | **Written decision (§6's three outcomes):** which operations gitoxide takes over in-process now vs. stay on the `git` binary. Transport/merge default to the `git` binary; this task decides gitoxide's *promotions*, not whether we can ship. |
| P0-T3 | **`GitBackend` impl: git-binary transport + gitoxide plumbing + `RepositoryStorage` bridge (XL — decomposed)** | XL | P0-T2 | See sub-tasks | See sub-tasks |
| P0-T3a | └ Bridge gitoxide plumbing onto `RepositoryStorage` (mmap packs, range reads) | L | P0-T2 | Read/graph/diff of a ≥1GB / ≥50k-commit repo within an agreed time budget; no full-object-into-memory loads | Bench suite green; memory ceiling asserted under a large-repo operation. **Partially discharged 2026-07-27 by PFIX-5** (dropped from Phase 0's re-slice, carried as debt — see `tasks/phase-0-context.md`): the ≥1GB/≥50k-commit corpus, bench suite, and asserted memory ceiling all exist and pass (`apps/xtask -- bench-storage`), proving *gitoxide* loads no full objects into owned memory. **The `RepositoryStorage` bridge itself remains unbuilt and unmeasured** — the bench drives `gix` against the repo directory, not the trait. See `ARCHITECTURE.md` §9 #1's status note. |
| P0-T3b | └ Server transport via `git` binary (`upload-pack`/`receive-pack`, protocol v2) behind `GitBackend` | L | P0-T2 | Real `git` CLI clones/fetches/pushes against the corpus; `git fsck` clean after round-trip | Integration suite (git CLI as client) green in CI; concurrent-push test confirms correct non-fast-forward rejection; migration to gitoxide transport tracked as a later, seam-local swap |
| P0-T3c | └ Idempotent `update_ref` CAS + ref table | M | P0-T5 | Duplicate-delivery test: same push applied twice → second is a no-op success, not a conflict (§4.3) | CAS + idempotency tests green |
| P0-T4 | `RepositoryStorage` (filesystem) contract + local impl | M | — | Contract suite (repo_dir / open_pack mmap / range read / write / list) 100% pass | Trait + local-FS impl merged; contract suite documented so CephFS/NFS (P1) and fork decorator reuse it unchanged. *(BlobStore/S3 is P1-T5, not here — §4.9)* |
| P0-T5 | Metadata schema + Liquibase changelogs (shard-keyed by `repo_id`, §4.12) | M | — | Changelog applies cleanly to fresh Postgres; a rollback changeset tested; hot tables lead-keyed by `repo_id`/`org_id` | Changelogs in `db/changelogs/`; CI runs migrations against Postgres; `MetadataRepository` contract tests green. **SQLite dual-support retired (2026-07-27):** only Postgres was ever exercised in the spike, and Phase 1's org tree needs Postgres-only `ltree` (§4.4a) with no SQLite equivalent — Postgres is the sole metadata backend. |
| P0-T6 | Hook dispatcher — `RepositoryUpdated` event | S | P0-T3 | Event published exactly once per successful push, never on a rejected push (test consumer asserts) | Event schema versioned and documented; test-consumer assertion in CI |
| P0-T7 | Auth — JWT verification + local-password dev path | M | — | Auth test matrix (valid/invalid/expired token, correct/incorrect password) 100% pass | Dev-only path feature-flagged and documented as non-enterprise (§9 risk); security review sign-off before phase exit |
| P0-T8 | REST API + OpenAPI contract | M | P0-T3, P0-T4, P0-T5, P0-T7 | e2e test: create repo → push via git CLI → read back via API | e2e test green in CI; OpenAPI spec contract-tested against the implementation. *(Web UI is the UI Workstream, not this task.)* |

**Phase 0 exit criteria:**
- A developer can, on one node: create a repo, authenticate (dev auth), and clone/push/fetch over Smart HTTP, verified via the git CLI and REST API (UI shell tracked separately in the UI Workstream).
- P0-T1–T8 test suites green in CI — this becomes the baseline regression gate for every later phase.
- **P0-T2's decision is made and recorded** (one of §6's three outcomes) — which git operations run on gitoxide in-process vs. the `git` binary. Launch transport/merge on the `git` binary is the default, so this gate cannot block Phase 0→1. **Met 2026-07-27 via PFIX-5: outcome (1), conditionally** — adopt gitoxide for read-shaped in-process operations; transport unmeasured and unchanged. Decision recorded in `ARCHITECTURE.md` §6 ("Gate outcome"), reasoning and caveats in `tasks/phase-fix-context.md`.
- Zero known data-corruption bugs (`git fsck` clean across the full test corpus after round-trip).

---

## Phase 1 — Enterprise Core

**Objective:** AuthN/Z, storage breadth, hierarchical orgs, forks, secrets.
**Entry criteria:** Phase 0 exit criteria met.

| ID | Task | Size | Depends on | Metric | Definition of Done |
|---|---|---|---|---|---|
| P1-T1 | Keycloak JWT verification (enterprise path) | M | P0-T7 | Token-verification matrix incl. JWKS rotation (old key valid during grace period, new key adopted within a defined window) | Integration test against a real Keycloak (testcontainers) covers happy path + expired/invalid signature + rotation; ops runbook written (Keycloak/OpenResty deployment itself is an infra deliverable, not platform code — §3.1) |
| P1-T2 | PAT auth for git-over-HTTPS clients *(SSH key auth moved to P3-T6 — 2026-07-27)* | M | P0-T7 | Clone/push via HTTPS+PAT succeed; revoked PAT rejected immediately | Security test suite green; DB-inspection test confirms PATs are never stored except as an argon2 hash. **SSH key auth deferred to Phase 3 (P3-T6):** it can't be exercised until the russh SSH *transport* exists, which is Phase 3 — decomposing Phase 1 surfaced that `P1-T2`'s "clone via SSH key" was unbuildable before then. |
| P1-T3 | Hierarchical orgs (`ltree`) + casbin RBAC/ABAC inheritance + decision caching | L | P0-T5 | Permission-resolution matrix (inherit-allow, override-deny, override-allow, most-specific-wins) 100% pass; permission-check latency — *baseline in this task*; cache hit-rate baselined | Matrix green; latency baseline → regression-guarded SLO; **decision cache + `PolicyChanged`-event invalidation implemented and tested** (a role change propagates to all nodes within one bus hop, §4.4a); org-tree reorg tested under concurrent reads |
| P1-T4 | Forks via `ForkAwareRepositoryStorage` (§4.6, §4.9) | M | P0-T4 | Fork-creation time and marginal storage roughly constant across ≥2 parent-repo sizes | Integration test forks a large synthetic repo, asserts near-constant creation time/storage via the alternates-style decorator; cross-fork MR source/target resolution tested |
| P1-T5a | `BlobStore` (LFS/artifacts) on S3/MinIO via OpenDAL | M | — | `BlobStore` contract suite passes against MinIO (testcontainers); presigned GET/PUT round-trip works | Streaming get/put + presign tested; backend selection is config-only, proven by config swap |
| P1-T5b | Shared `RepositoryStorage` compatibility profile on CephFS/NFS (multi-node hot path, §4.9) | L | P0-T4 | P0-T4's contract suite passes over a shared CephFS/NFS mount; concurrent multi-node access correctness verified | Parity suite green on shared FS; latency vs. local NVMe measured and documented; explicitly recorded as a small/shared deployment profile, not the target in-region redundancy proof |
| P1-T6 | Secrets — `SecretStore` trait + KMS-envelope impl (§4.10) | M | P0-T5 | Round-trip encrypt/decrypt via KMS-held KEK; DB-inspection test confirms only ciphertext in `SECRET` | Envelope impl merged; every decrypt emits an `AUDIT_EVENT`; security review sign-off; Vault impl deferrable as drop-in |
| P1-T7 | Branch protection & repository ACLs | M | P1-T3 | Protected-branch rejection matrix (direct push, force-push, documented admin override) 100% pass | Enforcement integration tests green; policy/override model documented |
| P1-T8 | Audit service + per-consumer dead-letter framework (§4.2) | M | P0-T6 | Event-type coverage: every domain event has an audit-record type; poison-message test: a malformed event goes to DLQ and the consumer group keeps advancing | Completeness test fails the build if a new event ships without an audit handler; **reusable DLQ consumer wrapper** shipped for all bus consumers; audit log queryable via paginated API |
| P1-T9 | Signed outbound webhook delivery (retry/dead-letter) | M | P0-T6 | Chaos test: receiver fails N times then recovers → correct backoff retry count, or correct dead-letter after max attempts | Chaos test green; admin-visible delivery log implemented; reference HMAC-verification receiver script included in docs |

**Phase 1 exit criteria:**
- An org admin can provision a hierarchical org, onboard users via Keycloak, set branch protection, fork a repo, and see every privileged action in the audit log — demonstrated end-to-end in a recorded walkthrough.
- `BlobStore` swappable via config across ≥2 backends; the shared `RepositoryStorage` compatibility profile is validated on CephFS/NFS with latency measured against local NVMe, while target-availability storage requires the independent-copy/quorum workstream below.
- Secrets never appear as plaintext in Postgres (DB-inspection test); every decrypt is audited.
- Phase 0 regression suite still green.

---

## Phase 2 — Review & External CI/CD

**Objective:** Merge request workflow, and the two-seam integration with external CI/CD (no in-house engine).
**Entry criteria:** Phase 1 exit criteria met.

| ID | Task | Size | Depends on | Metric | Definition of Done |
|---|---|---|---|---|---|
| P2-T1 | **Three-way merge execution (XL — decomposed)** | XL | P0-T2 findings | See sub-tasks | See sub-tasks |
| P2-T1a | └ Merge on the `git` binary (launch path) + go/no-go on migrating to gitoxide | M | P0-T2 | Merge-correctness corpus (clean 3-way, conflicting, criss-cross) — `git`-binary path 100% correct; gitoxide-merge assessed against it | Launch merge shipping on the `git` binary via `GitBackend`; written decision on whether/when gitoxide's merge machinery is ready to take over — **not** libgit2 |
| P2-T1b | └ Merge/squash/rebase execution + conflict marking (whichever engine P2-T1a selects) | L | P2-T1a | Every corpus case merges or reports conflicts identically to reference `git`; produced trees are `fsck`-clean | Execution suite green; conflict output rendered correctly in a demo |
| P2-T2 | Diff engine (`gix::diff` + `similar`) | M | — | Diff output structurally matches `git diff` across the corpus; render performance — *baseline in this task* | Diff test suite green; UI renders inline + side-by-side for a real PR in a demo |
| P2-T3 | MR lifecycle (open/update/close/merge, draft, linked issues) | L | P2-T1, P2-T2 | 100% of defined state transitions covered; every invalid transition has a rejection test | State-machine test suite green; API contract published |
| P2-T4 | Reviewer & approval tracking (CODEOWNERS-style routing) | M | — | CODEOWNERS fixture suite (sample files + expected assignees) 100% match | Fixture suite green; required-approval-count enforcement tested |
| P2-T5 | Commit/branch indexing + commit comments + task-tracker linking (§4.8) | L | P0-T6 | Indexer lag (push → `COMMIT` row available) — *baseline in this task, then SLO*; replay-rebuild produces identical state to pre-drop | Idempotency test (process same event twice → identical state) green; one real `TaskTrackerConnector` (e.g. Jira) demoed end-to-end: commit message → reference extracted → ticket transitioned via a test tracker instance |
| P2-T6 | Check Run API + Merge Gate | L | P2-T3, P2-T4 | Combinatorial matrix (check state × approval state × conflict state) → correct allow/block, 100% coverage | Matrix green; staleness-timeout policy implemented and tested (a check stuck "pending" past the configured timeout surfaces as stale) |
| P2-T7 | Failure Summary Poster (auto-comment on failure) | S | P2-T6 | Given a defined `details_json` shape, generated comment matches an expected snapshot | Snapshot test green; a human (not just a test) signs off that the generated comment reads clearly |
| P2-T8 | Jenkins reference integration | M | P2-T6 | Full loop (push → webhook → clone via PAT → build → check-run posted with details) completes in a demo environment; webhook delivery success ≥99.9% across N attempts incl. induced failures | Working example Jenkinsfile committed to docs; recorded demo; setup runbook usable by an ops engineer without platform-team help |
| P2-T9 | ArgoCD reference integration | M | P2-T6 | Same shape as P2-T8, for manifest-repo push → ArgoCD sync → check-run posted | Same shape as P2-T8 |

**Phase 2 exit criteria:**
- A full PR workflow — diff, review, approval, Jenkins-gated merge, a real induced failure showing rich metadata inline on the PR — demonstrated end-to-end against a real (not mocked) Jenkins instance, recorded.
- ArgoCD reference integration demonstrated similarly.
- Phase 0+1 regression suite still green.

---

## Intra-region availability hierarchy and delivery order

The availability model is hierarchical rather than a single regional switch:

| Level | Failure handled | Required evidence |
|---|---|---|
| Node | Process, pod, disk, or node loss | The request path chooses a healthy copy; confirmed metadata and repository writes survive one node loss. |
| Availability zone | Loss of a local fault domain | Metadata and repository copies are placed across independent zones; a one-node dev cluster proves failover mechanics, not zone independence. |
| Region | Loss of the whole serving region | A single write region and an explicitly promoted read replica provide the recovery path; promotion is an operator-controlled event. |
| Inter-region | Regional disaster or planned evacuation | Replication is asynchronous, with a documented RPO/RTO; multi-writer active-active remains out of scope. |

The ratified G1 targets are measured over a 30-day window and by operation
class, not by process liveness:

| Operation class | Target |
|---|---:|
| Repository reads and API/MR operations | 99.99% |
| Repository writes | 99.95% |
| Degradable functions (search and semantic features) | 99.5% |

Delivery order is a gate, not a list of independent feature checkboxes:

1. Instrument the operation classes and targets (intra-region-redundancy 1.1 /
   service-availability G1), so later claims are based on successful operations rather than health
   checks.
2. Minimise each critical path, then make metadata confirmation and
   repository-object writes survive one in-region failure (1.3, 1.4, 1.6).
3. Make role changes and cold starts usable during recovery (1.2, 1.5).
4. Execute the failure drills and publish evidence (2.1–2.3), then run the
   scheduled suite from the repository's CI workflow (2.4).
5. Only after the intra-region gate is green should Phase 5's asynchronous
   inter-region replication and promotion work be accepted. A green liveness
   check, an untested replica, or a shared filesystem alone does not discharge
   this gate.

## Phase 3 — Scale-Out

**Objective:** Prove statelessness and horizontal scale under load; add search, SSH, mirroring.
**Entry criteria:** Phase 2 exit criteria met and the intra-region availability gate above has current drill evidence.

| ID | Task | Size | Depends on | Metric | Definition of Done |
|---|---|---|---|---|---|
| P3-T1 | Ref-CAS load test under stateless multi-node concurrency | L | P0-T3, Phase 1 complete | Sustained concurrent-push throughput — *baseline in this task, then regression-guarded SLO*; correct non-fast-forward rejection rate for genuine conflicts (~100%) | Load-test report published; regression alert configured for future throughput degradation |
| P3-T2 | Advisory-lock lease pattern under PgBouncer transaction pooling | M | P3-T1 | Integration test against the *actual pooled* connection setup proves no double-claim under concurrent attempts | Pooled-connection integration test green — this closes the specific risk flagged in `ARCHITECTURE.md` §9, not just a feature implementation |
| P3-T3 | Repository maintenance (gc/repack) using the lease pattern | M | P3-T2 | Chaos test: repeated concurrent push-during-gc, N iterations, zero corruption | Chaos test green; gc scheduling (frequency/trigger) documented |
| P3-T4 | `cluster-service` — membership & observability (no sticky routing) | M | — | Node join/leave reflected on a dashboard within a defined latency; killed node's in-flight requests fail over with zero manual intervention | Chaos test (kill a node under load) passes; dashboard demoed |
| P3-T5 | `tantivy` search service | L | P2-T5 | Index freshness lag — *baseline, then SLO*; fixture-query relevance suite passes | Relevance suite green; performance benchmark at a defined corpus size documented |
| P3-T6 | SSH transport via `russh` (protocol parity) **+ SSH key auth (moved here from P1-T2, 2026-07-27)** | M | P0-T3 | P0-T2/T3's operation-parity corpus, run over SSH, matches HTTPS-transport results; clone via SSH key succeeds, wrong key rejected | Parity suite green; SSH key auth co-located with the transport it depends on — key validation self-issues the same JWT-shaped identity as PAT (§3.3) |
| P3-T7 | `mirror-service` with lease-based scheduler dedup | M | P3-T2 | Chaos test: 3 replicas running the scheduler simultaneously → a given job runs exactly once per tick (verified via actual remote-fetch call count) | Dedup chaos test green; pull-mirror sync lag baselined as SLO |
| P3-T8 | Backup/restore cross-store consistency (§4.11) | L | P3-T1 | Restore-consistency chaos test: back up under active push load, restore, assert **zero refs pointing at missing objects** | Objects-lead-refs backup ordering implemented; `fsck`-on-restore quarantines danglers into `recovered/`; test green — untested DR does not count as done |
| P3-T9 | Postgres write-ceiling measurement + shard-readiness audit (§4.12) | M | P3-T1 | Sustained ref-update/push throughput ceiling of a single primary — measured, documented, alerted | Ceiling published as an SLO with a "plan sharding" trigger threshold; audit confirms all hot tables are `repo_id`/`org_id` lead-keyed so the eventual split is mechanical |

**Phase 3 exit criteria:**
- Platform runs on ≥3 nodes with no sticky routing, survives a node-kill chaos test with zero manual intervention and zero data loss.
- Backup/restore produces a consistent repository (zero dangling refs) under active-push load — proven by chaos test, not asserted.
- Single-primary write ceiling measured and turned into a monitored SLO with a sharding-trigger threshold.
- Search and SSH parity confirmed via automated suites.
- Phase 0–2 regression suite still green.

---

## Cross-Cutting Workstream A — Web UI *(continuous, starts Phase 0)*

**Why this is its own workstream, not line items:** a credible GitHub/GitLab-class UI is realistically **30–40% of total product effort**. Folding it back into "a minimal UI" (as the first draft did) is the single most likely way this schedule silently slips. It runs in parallel with the backend phases, each UI increment gated on the backend API it consumes.

| ID | Task | Size | Tracks | Definition of Done |
|---|---|---|---|---|
| UI-1 | App shell, auth, repo browse | L | Phase 0 | Login (dev auth → Keycloak), repo list, file tree, blob view with syntax highlighting; e2e test against the real REST API |
| UI-2 | Commit history, blame, branch/tag views | L | Phase 0–1 | History pagination, blame view, ref switcher; performance acceptable on a large-history repo |
| UI-3 | Org/admin console (hierarchy, members, roles, branch protection) | L | Phase 1 | Admins manage the org tree, role bindings, and protection rules entirely from the UI |
| UI-4 | Diff & review UI (side-by-side + inline, comment threads, approvals) | XL | Phase 2 | Full MR review flow — diff, inline comments, approve/request-changes, check-run status display — driven end-to-end in a demo |
| UI-5 | Check-run / CI status surfacing + failure annotations | M | Phase 2 | Failed check `details_json` + file/line annotations render inline on the diff |
| UI-6 | Search UI, mirror status, admin dashboards | M | Phase 3 | Code search results, mirror sync status, node/health dashboards |

**Workstream exit criteria:** each UI increment is demoed against the *real* backend (never a mock) at the end of the phase it tracks; accessibility and responsive-layout checks are part of each increment's DoD, not a final pass.

## Cross-Cutting Workstream B — Migration & Import *(epic, target ~Phase 2–3)*

**Why:** enterprises rarely adopt a git platform they can't import into; a missing import path is frequently a procurement blocker, not a nice-to-have. Scoped as an epic here; break into tasks when scheduled (targeted once Review/§4.8 metadata exists to import into).

**Exit criteria (to be broken into tasks when scheduled):**
- Repository import (git history + LFS) from GitHub, GitLab, and Gitea, verified `fsck`-clean against the source.
- Metadata import — issues/MRs/comments where a source API exposes them — mapped onto the platform's `MERGE_REQUEST`/`COMMENT`/`TASK_REFERENCE` model, with a documented fidelity matrix (what maps cleanly, what is lossy).
- Idempotent, resumable import (a failure mid-import re-runs without duplication) and an admin-visible import status/report.

## Phase 4 — Advanced Enterprise *(epic-level scope)*

**Scope:** WASM plugin marketplace; partial clone/promisor remote; Kata Containers `runtimeClass` readiness.

**Exit criteria (to be broken into tasks when this phase is actually scheduled):**
- At least one WASM plugin runs with demonstrated sandbox isolation (resource-limit enforcement test; a sandbox-escape attempt is blocked).
- Partial clone measurably reduces bytes transferred for a defined checkout pattern.
- Kata Containers `runtimeClass` validated in a test cluster with measured isolation overhead.

## Phase 5 — Geo-Replication *(epic-level scope)*

**Scope:** Single write-region + regional Postgres read replicas + replicated object storage, entered only after the intra-region availability gate has current evidence.

**Exit criteria:**
- Regional read-latency improvement demonstrated and measured from a simulated remote client.
- Documented RPO/RTO for the read replica.
- Regional promotion is tested as a recovery procedure, not used to cover an ordinary node or availability-zone failure.
- Explicit non-goal restated: multi-writer active-active remains out of scope.

## Phase 6 — In-House Pipeline Engine *(optional, epic-level scope)*

**Trigger condition — only scope this phase if it's actually met:** Jenkins/ArgoCD integration from Phase 2 is judged insufficient, evidenced concretely (e.g., documented ops burden from Jenkins' JVM footprint, or a stated product need for pipeline state inside the platform's own UI) — not scheduled speculatively.

**Exit criteria, if triggered:**
- A pipeline run entirely in-house achieves feature parity with the Phase 2 reference Jenkins pipeline on a defined benchmark.
- No duplicate job execution under simulated Kafka redelivery (chaos test).
- Merge Gate requires **zero code changes** to consume in-house-engine-produced check runs — proving the decoupling designed in Phase 2 actually held.

## Phase 7 — Code Intelligence & Agent Substrate *(epic, `ARCHITECTURE.md` §4.13)*

**Why:** make the platform a place AI agents (and humans onboarding onto a codebase) can *work*, not just read — removing the concrete pains an agent hits: cold-start context hunting, textual-search misses, lost "why," no feedback loop, and nowhere to safely act. Built entirely as event-fed read-models behind the API/plugin boundary, so `git-service` is untouched (Principle 8). Some pieces reuse existing data and are cheap; others need real infra — hence epic-level here, to be tasked when scheduled. **Cheap early wins (MCP wrapper over the existing REST API; change-provenance tags) can land opportunistically from Phase 2 without waiting for the full epic.**

**Sub-capabilities (each becomes its own tasks when scheduled):**
- **7A — Agent Gateway (MCP) + agent identity.** MCP server exposing platform capabilities as typed tools; agent principals as a first-class kind with capability-scoped, short-lived tokens (reuses §3.3 JWT + §4.4a casbin); propose-not-merge default; full audit + rate-limit + kill-switch.
- **7B — Code Intelligence Graph (SCIP).** Per-push defs/refs/call-graph/ownership index as a read-model; exact "find references / callers / owner."
- **7C — Semantic Index (embeddings).** Incremental vector index over code/docs/MRs/ADRs; `Embedder`/`VectorIndex` traits, `pgvector` default; NL + similarity retrieval.
- **7D — Rationale Graph + `DECISION_RECORD`.** Traversable code→MR→review→ticket→ADR "why" graph over mostly-existing data.
- **7E — Provenance & Outcome Ledger.** Immutable author-kind/model/session provenance + change outcomes (merged/revised/reverted/incident).
- **7F — Ephemeral Agent Workspace.** Sandboxed checkout+build+test reusing Phase 4/6 k8s Job + Kata isolation.

**Exit criteria (to be broken into tasks when scheduled):**
- An agent, as a scoped principal, can via MCP: retrieve permission-filtered context, get precise references for a symbol, open an MR with a validated change from an ephemeral workspace, and have its authorship recorded in the provenance ledger — all audited, none of it able to exceed its granted capabilities.
- **Adversarial ACL test passes:** a low-privilege principal can *never* retrieve (semantic, graph, or provenance) any snippet it could not `git show` directly — the permission-leak risk (`ARCHITECTURE.md` §9) is proven closed, not assumed.
- Model-agnosticism proven: swapping the embedding/inference provider is a config change (identical suite re-run), with `model_id` recorded on every stored vector for reproducible re-indexing.
- AI-inferred content is distinguishable from human-authored ground truth in the data model and the UI.
- Deleting the entire `intelligence`/`agentgw` layer leaves the git platform fully functional (proves zero coupling into git — the §4.13 / §4.1 invariant).

## Phase 8 — Architecture Model & Conformance *(epic, `ARCHITECTURE.md` §4.14)*

**Why:** a C4 architecture description that is just a diagram in a markdown file drifts from the real code within months, silently — nobody notices because nothing checks it. This epic makes the description a queryable model instead: every element carries a real binding to a repository/path-glob/deployment address, so the model can be **compared against the code and the deployment inventory**, not just looked at. Full design in `tasks/architecture-model-plan.md` (20 accepted decisions, §8), with companion `tasks/architecture-model-feasibility-review.md`, `tasks/architecture-model-test-plan.md` (99 test cases), and `tasks/architecture-model-security-review.md` (14 security requirements, §10 of the plan) — this section is the compass-level summary; those files are the source of truth for implementation detail.

**Sub-capabilities, phased so each lands working on its own (`tasks/architecture-model-plan.md` §6):**
- **8a — Model & diagram.** `architecture.yaml` in the repository is the source of truth; a Postgres projection is rebuilt on every push (the same event-fed read-model shape §4.8/§4.13 already use). A C4 diagram renders from the projection with elements clickable through to the bound repository/path. New crate `architecture` (§4.1's "domain-specific table, not routed through `metadata`" convention, same as `intelligence`/`secrets`).
- **8b — Editing.** A web editor writes back through a real MR (reuses `propose_file_change`'s underlying git primitives, exposed as a new REST route since that MCP tool itself is agent-only), with optimistic-concurrency protection against a stale edit silently clobbering someone else's.
- **8c — Deployment view.** `ENVIRONMENT`/`DEPLOYMENT_UNIT` entities turn the model into a real deployment diagram — which version of which component is on which stand — sourced from a parsed inventory file, later reconciled against a CD-reported version.
- **8d — Conformance.** The reason this epic exists: a scheduled + push-triggered job compares the model's declared relations against two independent fact sources — SCIP references (L3, intra-repository, reuses Phase 7B's existing index) and inventory-derived service addresses (L2, inter-service, the one genuinely new fact source this epic adds) — and publishes drift as a `architecture/conformance` check run through the existing Merge Gate (§4.2a), same as any other check. Defaults to non-blocking (`neutral`); an operator opts into blocking.
- **8e — Diverse inventories.** A WASM adapter contract (reusing the existing `crates/plugin` sandbox, §4.5 — deliberately *not* a new "app" concept, since the sandbox's whole safety property is having no host imports at all) turns a vendor-specific inventory format into the platform's own normalized shape, swapping the built-in parser for a customer's real format without touching the trust boundary.
- **8h — Stable architecture identities.** Elements may declare an author-controlled `id` in `architecture.yaml`; the projection preserves it across display-name renames and exposes it through REST. Legacy name-only models remain readable, while OpenSpec/impact-analysis joins use explicit IDs rather than database UUIDs.

**A genuine architectural correction made while designing this epic, worth recording here:** the original framing considered making the whole feature a WASM plugin, mirroring "GitHub Apps." That doesn't fit this platform's own plugin design — `crates/plugin`'s WASM host is deliberately built with **zero host imports**, which is exactly what makes its sandboxing real (§4.5); the model needs the org-hierarchy authorization, the Merge Gate, and the job-lease scheduler, none of which a no-import sandbox can reach. The boundary instead runs between the **normalized model** (core, reuses those three) and the **inventory dialect** (plugin, pure bytes-in/bytes-out) — only 8e sits behind it, not the epic.

**Exit criteria (broken into per-slice DoDs in `tasks/phase-8-architecture-model.md` as each is scheduled):**
- A real `architecture.yaml`, pushed to a real repository, produces a real projection and a clickable diagram — proven end to end, not just unit-tested (`tasks/architecture-model-test-plan.md` part C's own acceptance walkthrough).
- A genuine architectural drift (an undeclared reference introduced in a real MR) is caught by a real check run and, with blocking enabled, genuinely refuses the merge — then a real fix (declaring the relation) makes the same MR pass.
- Every KRIT/ВЫС security requirement in `tasks/architecture-model-plan.md` §10 has a passing negative test (`tasks/architecture-model-test-plan.md` part D) — inventory secrets never surface in a finding, the diagram renderer cannot be used for XSS or mermaid-syntax injection, decompression of an uploaded SCIP index cannot exhaust memory.
- Deleting the `architecture` crate and its routes leaves the rest of the platform fully functional — the same zero-coupling invariant every other read-model layer in this plan already proves.

## Phase 9 — Specification & Traceability (SDD) *(epic, `ARCHITECTURE.md` §4.15)*

**Why:** the platform has no engineering entity above the repository except the organization — before this phase, `arch_source` is `PRIMARY KEY (repo_id)` and `decision_record`/`agent_task`/`task_reference` are all `repo_id NOT NULL`. `explain_commit` (Phase 7D) already answers "why does this code exist" through commit → MR → reviews → tasks → decisions; this epic is not a new traceability system, it adds the chain's missing top node — the requirement — and a **System**: a multi-repository engineering boundary with its own specs and changes, so AI agents work from the system's engineering model instead of rebuilding it from source on every task. Scoped from a 38-section product-vision document (`tasks/ai_native_git_multirepo_sdd_architecture.md`) across four rounds of architect/user review; roughly 40% of that document was already built or half-built by Phase 7/8. Full design, the audit of what already existed, and all 20 accepted decisions in `tasks/phase-9-context.md`; this section is the compass-level summary.

**The product criterion, applied to every sub-capability below:** a feature belongs here only if it strengthens platform facts, cross-repository coordination, or agent-native MCP access. Anything else is a second OpenSpec CLI — OpenSpec's own CLI already handles files-in-a-directory.

**Sub-capabilities, phased so each lands working on its own (`tasks/phase-9-specification-traceability.md`):**
- **9a — System + specs foundation.** `organization.kind ∈ {ORGANIZATION, GROUP, SYSTEM}` replaces the old `is_project` boolean — a System is a typed org node, not a second hierarchy, reusing the existing org `ltree` + casbin authorization. `system_repository (system_id, repo_id, role)` is explicit engineering composition, deliberately not derived from the org tree (a shared library wired in as a submodule must be able to join several Systems at once) — membership is a claim, not a grant: listing ACL-filters per repository, and adding one requires `admin` on that repository. New crate `crates/spec` projects `openspec/specs/` into Capability/Requirement/Scenario with stable, platform-allocated IDs (`REQ-REL-001`, carried as an HTML comment so vanilla OpenSpec tooling is untouched), using the same `source_sha`/`last_good_sha`/`parse_error` projection shape §4.14 established.
- **9b — System-level changes.** `spec_change` (system-scoped) and `repository_change` (one per touched repository, its own `PLANNED → READY → IN_PROGRESS → COMPLETED → VERIFIED → MERGED` lifecycle) are separate entities from the start — 1:1 today, 1:N by design, since a change spanning several repositories is the common case for this platform's real 16-repository validation target, not the exception. Scope is declared in git (`openspec/changes/<slug>/scope.yaml`); an immutable `spec_change_snapshot` pins the baseline sha per scoped repository. `repository_change` is reconciled on reimport, never wholesale-replaced, so execution progress survives an unrelated spec edit.
- **9c — Agent-native SDD.** MCP read tools over changes/requirements/capabilities; an adopt action links `agent_task` to `spec_change_task`/`repository_change` and moves the latter to `IN_PROGRESS`. Payoff point of the bounded slice: dogfooded on this monorepo by writing a real `openspec/` for it and building the next platform feature through the loop rather than through `tasks/*.md`.
- **9d — Multi-repo agent workspace** *(DONE)*. Coordinated branch creation, workspace status/diff, and task routing across a System's repositories, proven on a three-repository live fixture.
- **9e — Traceability** *(DONE)*. Closes the chain: requirement → repository_change → agent_task → commit/MR, over real data and Agent Activity UI links.
- **9f — Coverage + structural drift**. The `spec/traceability` check run projects the factual chain requirement delta → repository change → adopted agent task → commit/MR, and detects completed changes without artifacts or artifacts no longer reachable from the checked commit. It runs on the default branch or an open-MR branch and is consumed by the existing Merge Gate (§4.2a). Coverage is explicitly change-level until requirement-to-source/test links exist; findings are advisory (`success`) by default, matching §4.14's safe posture.
- **9g — Impact analysis** *(DONE; requires Phase 8's architecture model to carry stable element IDs — 8h)*. A join over `arch_binding` plus the dependency graph read from `.gitmodules` (a factual, ordinary root file, not an inferred heuristic) turns "what does changing this shared library affect" into a query over data that already exists.

**Deliberately excluded from this epic:** semantic (AI-driven) drift detection, a bundled "context pack" (the existing `semantic_search_commits`/`find_code_references`/`explain_commit` already cover it), a contract registry, cross-repo CI, System Revision, and natural-language query — each deferred for a reason recorded in `tasks/phase-9-context.md`, not overlooked.

**On-ramp for the real 16-repository system:** import all 16 as pull mirrors (NF-33) first — upstream stays authoritative, zero risk to real development — with the platform providing only the Engineering Intelligence layer (specs, changes, requirements, agent tasks, architecture projection, impact analysis) until trust is earned, at which point `detach` (already built) turns a mirror into an ordinary repository.

**Exit criteria for the bounded slice, 9a–9c (`tasks/phase-9-specification-traceability.md`):**
- A real `openspec/` tree, pushed to a real repository, produces a real projection — with a broken push proven not to destroy it.
- A `spec_change` spanning three real repositories from the 16-repository system shows its scope before any agent starts, and its baseline snapshot is immutable.
- An agent, over the real `/mcp` route, reads a change, adopts its tasks, claims one and completes it — with the requirement still reachable from the task.
- The next platform feature is built through this loop, not through `tasks/*.md`.
- Deleting `crates/spec` and its routes leaves the rest of the platform fully functional — the same zero-coupling invariant every other read-model layer in this plan already proves.
