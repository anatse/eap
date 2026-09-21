# Enterprise Git Platform — Target Architecture Proposal

**Status:** Architecture offer for review
**Scope:** Turns the principles in `README.md` into a concrete target architecture: system structure, technology selections, and a phased delivery plan.

---

## 1. Framing

The request is not "a Git server with plugins" — it's an enterprise developer platform where Git is one domain among several (identity, policy, CI/CD, artifacts, search, audit, clustering). The README already states the right instinct: **decouple Git storage from everything else, and enforce that decoupling at the trait/crate boundary, not by convention.**

This document proposes:

- A **target architecture** expressed at four C4 levels (Context → Container → Component → Code).
- Concrete **Rust crates** for each component, chosen for enterprise fit (LTS-quality, active maintenance, license compatibility).
- The **cross-cutting mechanisms** that make the "everything is a service" idea actually hold together in production: the event bus, the cluster/locking model, the metadata schema, and the plugin system.
- A **phased roadmap** so this ships as a working single-node product before it becomes a distributed one.

---

## 2. Guiding Principles

These sharpen the six principles already in the README into architectural rules that are checked by the compiler, not by code review discipline.

1. **The Git engine is a leaf, not a hub.** `git-service` implements `GitBackend` only. Its `Cargo.toml` must not depend on `auth`, `metadata`, `ci`, or `registry`. This is enforced by the workspace dependency graph (§4.1), not documentation.
2. **Storage is a trait — but the *right* trait for each access pattern.** No component touches `std::fs` or an S3 SDK directly. Two traits, because git's hot path and large-blob storage are physical opposites (§4.9): **`RepositoryStorage`** (POSIX-filesystem semantics — mmap, range reads — for packfiles/loose objects the git engine reads on every operation; in a target-availability profile it is backed by more than one independent in-region copy with quorum confirmation) and **`BlobStore`** (streaming, latency-tolerant, object-store-backed — for LFS blobs, CI artifacts, caches). Serving git objects from S3 fights the grain of git and is a design mistake many hosting projects make; this platform doesn't.
3. **AuthN and AuthZ are separate concerns, and AuthN is mostly delegated.** Identity federation (LDAP/SAML/Kerberos/OIDC) happens upstream at the enterprise auth gateway (Keycloak, fronted by nginx + OpenResty); the platform's own job is narrow — verify a JWT's signature, or validate the git-native credentials (SSH keys, PATs) that browser-oriented SSO doesn't cover — then hand Authorization a set of claims. Authorization never needs to know how a claim was produced.
4. **State changes are events, not function calls.** A push doesn't call the pipeline engine. It publishes `RepositoryUpdated`. Whatever chooses to care — an internal service, or an external system like Jenkins or ArgoCD reacting to a webhook — is equally a consumer, not a peer. At launch, nothing internal to the platform consumes CI/CD events at all: that job is delegated entirely to external tooling (§4.2a).
5. **The metadata database is metadata only.** Git blobs, trees, commits, and packfiles never enter PostgreSQL. Rows describe repositories; they don't contain them.
6. **Everything optional is a plugin.** Issue tracking, wiki, a second CI DSL adapter, a custom notifier — these are extensions loaded at a boundary, not `if` branches in core services.
7. **Single binary first, distributed system later — and the container diagrams are logical, not physical.** The platform ships as **one binary, one image, scaled as N identical stateless replicas** (§4.3). The "containers" in the C4 Container View below are *logical modules within that one deployable*, enforced by crate boundaries (§4.1), **not** separately-deployed microservices. This is a deliberate modular monolith: the event bus and trait boundaries make a later split into independent services mechanical if a specific component's scaling profile ever demands it, but nothing is split on day one. Where the text says "service," read "module" until that split actually happens.
8. **The platform is a first-class participant for *machines*, not only humans.** AI agents are principals with scoped, audited, revocable capabilities — not scripts wearing a human's PAT (§4.13). The platform's knowledge (structure, symbols, rationale, change outcomes) is *queryable* by machines through a stable typed interface (MCP + API), not scraped from HTML. And every AI capability is built as an **event-bus-fed read-model behind the API/plugin boundary** — the same pattern as search (§3) and the commit indexer (§4.8) — so `git-service` stays a leaf that knows nothing about embeddings, agents, or inference. AI is a *consumer* of the platform, exactly as CI/CD is (§2.4), never coupled into its core.

---

## 3. C4 Model

### 3.1 Level 1 — System Context

```mermaid
C4Context
  title System Context — Enterprise Git Platform

  Person(dev, "Developer", "Pushes code, opens merge requests, reviews, triggers pipelines")
  Person(admin, "Platform Administrator", "Manages orgs, policies, runners, quotas")
  Person(auditor, "Compliance / Auditor", "Reviews audit trail, access history")

  System_Ext(authgw, "Enterprise Auth Gateway", "nginx + OpenResty + Keycloak — existing infra, terminates TLS + OIDC login, federates LDAP/SAML/Kerberos upstream of the platform")

  System(platform, "Enterprise Git Platform", "Git hosting, code review, artifact registry, search")

  System_Ext(compute, "Kubernetes Cluster", "Runs every platform service as pods")
  System_Ext(objstore, "Object Storage", "S3 / MinIO / Azure Blob / GCS / NFS")
  System_Ext(chatops, "Notification Channels", "Slack, MS Teams, SMTP, generic webhooks")
  System_Ext(pkgclients, "Package / Container Clients", "docker pull/push, npm, cargo, Maven, etc.")
  System_Ext(cicd, "External CI/CD", "Jenkins, ArgoCD, or other — builds, tests, deploys. Not embedded in the platform (§4.2a)")

  Rel(dev, authgw, "browser / API login", "HTTPS + OIDC")
  Rel(authgw, platform, "forwards a verified JWT", "HTTPS")
  Rel(dev, platform, "clone / push (SSH key or PAT) / review", "SSH, HTTPS, gRPC, GraphQL")
  Rel(admin, platform, "administers", "REST / GraphQL")
  Rel(auditor, platform, "reads audit log", "REST / GraphQL")
  Rel(platform, compute, "runs as pods", "Kubernetes API")
  Rel(platform, objstore, "reads/writes git objects, LFS, artifacts", "S3 API / NFS")
  Rel(platform, chatops, "sends notifications", "Webhooks / SMTP")
  Rel(pkgclients, platform, "pull/push packages", "OCI / npm / Maven / Cargo protocols")
  Rel(platform, cicd, "delivers signed webhooks on RepositoryUpdated / MergeRequestOpened", "HTTPS")
  Rel(cicd, platform, "clones/fetches via git protocol; posts build/deploy status back", "SSH/HTTPS + REST")
```

> Identity federation (LDAP/SAML/Kerberos/OIDC) is treated as **out of scope for platform code** — it's Keycloak's job, and Keycloak is already the enterprise standard for this. The platform only ever handles a JWT and, for git-native clients that can't do a browser redirect, an SSH key or a personal access token (§4.4a covers exactly how these converge).
>
> Likewise, CI/CD execution is treated as **out of scope for the initial build.** The platform never embeds Jenkins, ArgoCD, or any pipeline engine — it exposes exactly two integration points (an outbound webhook and an inbound generic commit-status API, §4.2a) and lets an external tool own the rest. Git and CI/CD stay as decoupled operationally as they already are structurally (§2, principle 4).

### 3.2 Level 2 — Container View

```mermaid
C4Container
  title Container View — Enterprise Git Platform

  Person(dev, "Developer")
  System_Ext(edge, "Enterprise Auth Gateway", "nginx + OpenResty + Keycloak")
  System_Ext(cicd, "External CI/CD", "Jenkins / ArgoCD / other — not part of this system (§4.2a)")

  System_Boundary(platform, "Enterprise Git Platform — ONE binary/image, N identical replicas; the 'containers' below are logical modules, not separate deployables (§2.7, §4.3)") {
    Container(gw, "API Gateway", "Rust, axum + tower", "Verifies JWTs (jsonwebtoken + Keycloak JWKS) forwarded by the edge gateway; routes REST/GraphQL/gRPC/Git-HTTP/SSH; rate limiting")
    Container(webui, "Web UI", "TypeScript SPA", "Browse, review, admin console — talks to the gateway only")
    Container(gitsvc, "Git Service", "Rust: git-binary transport + gitoxide plumbing", "Smart HTTP, SSH, LFS, pack negotiation, hooks — knows nothing else; transport via git binary, reads/diffs via gitoxide (§6)")
    Container(identity, "Identity Service", "Rust, jsonwebtoken", "Verifies Keycloak-issued JWTs via JWKS; validates SSH keys and PATs for git-protocol clients and self-issues JWT claims for them")
    Container(authz, "Authorization Service", "Rust, casbin-rs", "RBAC/ABAC, hierarchical org inheritance, repo & branch policy evaluation")
    Container(registry, "Artifact & Registry Service", "Rust", "OCI images, generic artifacts, language packages")
    Container(search, "Search Service", "Rust, tantivy", "Code, issue, and commit search index")
    Container(audit, "Audit Service", "Rust", "Append-only audit trail")
    Container(notify, "Notification Service", "Rust", "Signed outbound webhooks (incl. CI/CD triggers), email, chat integrations")
    Container(cluster, "Cluster/Coordination Service", "Rust", "Node membership & observability only — no sticky routing, no bespoke lock subsystem; coordination is Postgres advisory-lock leases (§4.3)")
    Container(plugin, "Plugin Host", "Rust, wasmtime", "Loads sandboxed extensions")
    Container(review, "Review & Collaboration Service", "Rust", "Merge requests, diffs, reviews, comments, merge execution; commit/branch metadata index and external task linking (§4.8); generic commit-status API for external CI/CD")
    Container(mirror, "Mirror Service", "Rust, tokio-cron-scheduler", "Scheduled push/pull mirrors to and from external Git remotes")

    ContainerDb(pg, "Metadata Store", "PostgreSQL (SQLite for dev/single-node)", "Repos, org hierarchy, permissions, MR/review state, encrypted secret ciphertext (§4.10)")
    ContainerDb(repostor, "Repository Storage", "RepositoryStorage — local POSIX FS or replicated copies", "Git packfiles & loose objects — POSIX hot path, NOT S3; target HA requires independent in-region copies and quorum (§3.3, §4.9)")
    ContainerDb(blob, "Blob Store", "OpenDAL — S3 / MinIO / Azure / GCS", "LFS blobs, CI artifacts, caches — large, write-once, latency-tolerant (§4.9)")
    ContainerDb(secrets, "Secret Backend", "Vault / KMS-envelope", "Secret values — plaintext never in Postgres (§4.10)")
    ContainerQueue(bus, "Event Bus", "Kafka protocol (rdkafka) — Redpanda by default", "Domain events")
    ContainerDb(cache, "Cache", "Redis", "Rate limits, JWT revocation cache only — not used for coordination (§4.3)")
  }

  Rel(dev, edge, "browser / API login", "HTTPS + OIDC")
  Rel(edge, gw, "forwards verified JWT")
  Rel(dev, gw, "git protocol (SSH key / PAT)", "SSH / HTTPS")
  Rel(gw, webui, "serves")
  Rel(gw, gitsvc, "routes git operations")
  Rel(gw, identity, "authenticates")
  Rel(gw, authz, "authorizes")
  Rel(gw, review, "MR / review API")
  Rel(gw, registry, "package/registry API")
  Rel(gw, search, "search API")
  Rel(gw, audit, "audit query API")

  Rel(gitsvc, repostor, "reads/writes packfiles & loose objects (hot path)")
  Rel(gitsvc, blob, "LFS blobs via BlobStore")
  Rel(gitsvc, pg, "repo metadata; REF read-model — refs CAS'd by git on disk (§3.3)")
  Rel(gitsvc, bus, "publishes RepositoryUpdated")

  Rel(search, bus, "reindexes on events")
  Rel(audit, bus, "subscribes to all events")
  Rel(notify, bus, "subscribes to notification-worthy events")
  Rel(identity, pg, "user/session store")
  Rel(authz, pg, "policy store")
  Rel(cluster, pg, "advisory-lock leases for maintenance & scheduled-job dedup (§4.3)")
  Rel(plugin, bus, "publishes/subscribes as any other service")
  Rel(review, gitsvc, "diff, merge-base, merge, create_commit, update_ref")
  Rel(review, pg, "MR/review/comment/commit-index/task-link state")
  Rel(mirror, gitsvc, "fetch_from_remote / push_to_remote")
  Rel(mirror, pg, "mirror config + last-sync status")
  Rel(mirror, secrets, "resolves remote credentials by secret_id (§4.10)")
  Rel(registry, blob, "stores OCI layers & artifacts")

  Rel(notify, cicd, "delivers signed webhook on RepositoryUpdated / MergeRequestOpened", "HTTPS, HMAC-signed")
  Rel(cicd, gw, "clones/fetches via git protocol (PAT or deploy key)", "SSH / HTTPS")
  Rel(cicd, review, "posts build/deploy status", "REST — Commit Status API")
  Rel(cicd, registry, "pushes/pulls build artifacts", "OCI / REST")
```

### 3.3 Level 3 — Component Views

#### Git Service

```mermaid
C4Component
  title Component View — Git Service

  Container_Boundary(gitsvc, "Git Service") {
    Component(proto, "Protocol Handlers", "axum + russh", "Smart HTTP (upload-pack/receive-pack), SSH transport")
    Component(lfs, "LFS Handler", "Rust", "Git LFS batch API, pointer file rewriting")
    Component(transport, "Transport engine", "git binary (subprocess)", "upload-pack / receive-pack / protocol v2 — primary at launch (§6)")
    Component(plumbing, "Plumbing engine", "gitoxide (gix)", "reads, graph walk, diff, blame, merge-base — in-process (§6)")
    Component(maintlock, "Maintenance Lease", "Postgres advisory-lock claim + lease row", "Held only during gc/repack for this repo — never on the push hot path (§4.3)")
    Component(repoAdapter, "RepositoryStorage adapter", "POSIX FS / replicated backend", "gitoxide opens repo dirs & mmaps packs directly; placement and quorum stay behind the storage contract (§3.3, §4.9)")
    Component(lfsAdapter, "BlobStore adapter", "OpenDAL", "LFS blob get/put, streaming + presigned URLs (§4.9)")
    Component(hooks, "Hook Dispatcher", "Rust", "pre-receive / post-receive → domain events")
  }

  ContainerDb(repostor, "Repository Storage", "POSIX FS or replicated RepositoryStorage", "")
  ContainerDb(blob, "Blob Store", "OpenDAL (S3/…)", "")
  ContainerDb(pg, "Metadata Store", "Postgres", "ref pointers, repo config, maintenance leases")
  ContainerQueue(bus, "Event Bus", "Kafka protocol", "")

  Rel(proto, transport, "delegates clone/fetch/push (wire protocol)")
  Rel(proto, plumbing, "delegates reads/diffs/graph queries")
  Rel(proto, lfs, "routes LFS requests")
  Rel(transport, repoAdapter, "reads/writes packfiles & loose objects")
  Rel(plumbing, repoAdapter, "mmaps packs, reads objects")
  Rel(lfs, lfsAdapter, "stores/serves LFS blobs")
  Rel(transport, pg, "claims per-repo write lease before the push; mirrors resulting refs into REF (§3.3)")
  Rel(transport, maintlock, "acquired only for gc/repack, on any node")
  Rel(repoAdapter, repostor, "")
  Rel(lfsAdapter, blob, "")
  Rel(hooks, bus, "publishes RepositoryUpdated, RefUpdated")
```

> **Ref authority: git writes the refs, Postgres serialises the writers, Postgres mirrors the result.** While transport rides the `git` binary (§6), `receive-pack` takes the ref lock, verifies the expected old value, and commits the update **before our code is ever consulted** — so a design claiming Postgres performs the ref CAS would be describing something the code cannot do. The compare-and-swap is real and correct; it simply executes one layer down, inside git, against the repository on disk.
>
> Postgres carries a **`REF` read-model**, not the write boundary: a `reference-transaction` hook (git ≥ 2.28) fires on every ref transaction and mirrors the committed result into `REF`, lead-keyed by `repo_id` (§4.12), giving §4.4/§4.8 the queryable ref state they need. Because it is a read-model and not a gate, a **failed or lagging mirror never invalidates a push that already landed** — divergence is reconcilable against `git for-each-ref`, the same replay-and-reconcile property §4.8's `COMMIT` index relies on. (Postgres being *down* is a different matter: the write lease below is taken first, so the push is rejected before it ever reaches the mirror. The read-model's tolerance covers mirror failures, not database outages.) Packfiles and loose objects go to `RepositoryStorage` (§4.9).
>
> **We do not rely on the filesystem to arbitrate concurrent writers. Postgres does — by serialising them, one repository at a time.** Depending on cross-node atomicity of `O_CREAT|O_EXCL` would be the fragile design: on NFS it is historically unreliable, and on any S3-as-filesystem mount (`s3fs`, `goofys`, `mountpoint-s3`) it does not exist at all while *looking* like POSIX, so refs would corrupt silently. Instead, **a node accepting a push takes a Postgres lease on `repo_id` before touching the repository** — the same claim-and-lease primitive §4.3 defines for gc/repack, applied to the push path, sharing one generic `JOB_LEASE(repo_id, job_kind, holder_node, expires_at)` table. A second node pushing to the same repository waits or is told to retry, so **two writers never race in the first place** and git's on-disk locking is only ever exercised single-writer. *(Implementation note: the claim is a single atomic `INSERT ... ON CONFLICT DO UPDATE ... WHERE expires_at < now()`. §4.3 describes the claim as an advisory lock followed by writing the lease row — two steps, the lock existing only to close the check-then-insert race, which the conflict clause closes by itself. Same pattern, one statement.)*
>
> **What this costs, and what it does not.** The lease is one short transaction *per push*; **clone/fetch take no lease at all** and stay fully stateless across every node, which is what keeps a large cluster viable. A push already costs hundreds of milliseconds, so the round-trip disappears into it. The real price is accepted deliberately: **Postgres becomes a dependency of the write path** — if it is unavailable, pushes are rejected while reads keep serving.
>
> **Correction, 2026-07-30 (P1-10).** "Reads keep serving" was re-verified under real multi-node conditions (§4.9's P1-10 block has the full writeup) and found still false in one place Finding 3 (2026-07-29) didn't cover: PAT authentication itself (`auth::pat::verify`) hit Postgres directly, uncached, on *every* request — so a warmed `repo_address_cache`/`org_path_cache` couldn't save a read once authentication itself started failing during an outage, which is every authenticated request, not an edge case. Fixed the same way — a stale-answer fallback — but PAT verification needed a stricter rule than repo-address/org-path resolution: it must fall back only when Postgres is genuinely unreachable, *never* when Postgres gave a real, current answer (a revocation), or a cached success would let a revoked token keep authenticating. The fix is real end to end, verified against real Postgres actually being stopped, across two independent real nodes.
>
> **The filesystem requirement drops accordingly** — from "atomic cross-node `O_EXCL`" to plain **close-to-open consistency** when repository ownership moves between nodes, which NFS provides reliably. That is the whole point of serialising writers rather than arbitrating them. S3 remains `BlobStore`-only regardless (§4.9): it is not a filesystem and the git hot path needs mmap and seek, not just consistency.
>
> **Why this shape, recorded so it isn't re-litigated** (ratified 2026-07-28; reasoning, experiments, and the rejected alternatives in `tasks/phase-fix-context.md`): the industry does not solve this with shared-filesystem locks either. GitHub (DGit/Spokes) and GitLab (Gitaly Cluster/Praefect) both keep repositories on **local** disks with an explicit coordinator electing a single writer — Praefect's coordinator state lives in Postgres. Shared-filesystem deployments (Bitbucket DC, Gitea-on-NFS) carry exactly the fragile requirement this design avoids. We keep the shared filesystem — thousands of nodes cannot each hold full replicas of large repositories, so the local-disk-plus-replication model does not scale to our target — but we adopt the same *arbitration* idea: one writer per repository, chosen by a coordinator.
>
> **Rejected: a Postgres CAS on every ref transaction** (a `reference-transaction` hook vetoing in the `prepared` phase — verified to work, but it hits the database once per ref inside an already-held file lock, and needs two-phase compensation on abort). Same guarantee as the lease, an order of magnitude more expensive and more moving parts. **Revisit trigger for the whole model:** when transport moves in-process (Phase 3+, §6's gitoxide promotion) we own the ref write directly, and refs can become Postgres-authoritative without hooks at all. Alternative coordinators (etcd/Raft) and the local-disk-plus-replication model stay on the research track, not discarded.

#### Identity & Authorization

```mermaid
C4Component
  title Component View — Identity & Authorization

  System_Ext(keycloak, "Keycloak", "Federates LDAP/SAML/Kerberos/OIDC upstream; issues JWTs for browser & API clients")

  Container_Boundary(idsvc, "Identity + Authorization") {
    Component(idfacade, "IdentityProvider facade", "Rust trait", "authenticate() / refresh() / user()")
    Component(jwtverify, "JWT Verifier", "jsonwebtoken crate", "Verifies Keycloak-issued JWT signature + claims against cached JWKS")
    Component(jwks, "JWKS Cache", "Rust, reqwest", "Periodically refreshes Keycloak's public signing keys")
    Component(patauth, "PAT Validator", "argon2 crate (hash-at-rest) + jsonwebtoken", "Validates personal access tokens for git-over-HTTPS/API clients, self-issues a JWT")
    Component(sshauth, "SSH Key Validator", "russh + jsonwebtoken", "Matches SSH public keys for git-over-SSH, self-issues a JWT")
    Component(authzengine, "Authorization Engine", "casbin-rs", "RBAC + ABAC policy evaluation, walks org hierarchy for inherited grants")
    Component(policystore, "Policy Store", "Postgres-backed casbin adapter")
  }

  Rel(keycloak, jwks, "publishes")
  Rel(idfacade, jwtverify, "impl — enterprise path")
  Rel(idfacade, patauth, "impl — git protocol path")
  Rel(idfacade, sshauth, "impl — git protocol path")
  Rel(jwtverify, jwks, "verifies signature against")
  Rel(idfacade, authzengine, "passes verified claims (one JWT format, three issuers)")
  Rel(authzengine, policystore, "loads RBAC/ABAC rules")
```

> **One claims format, three ways to get there.** Browser and API clients get a JWT from Keycloak, verified against its JWKS — the platform never implements LDAP, OIDC, SAML, or Kerberos itself; that protocol surface belongs entirely to Keycloak. Git-native clients that can't do a browser OIDC redirect (`git push` over SSH, or over HTTPS with a personal access token) authenticate directly against the platform, which then self-issues a short-lived JWT with the same claim shape so Authorization never has to branch on how the caller got in. `argon2` is retained only as a hashing utility for PATs (and an optional local username/password path for standalone/dev installs that have no Keycloak in front) — it is not a competing auth protocol.

#### (Optional, Deferred) In-House Pipeline Engine & CI Controller

**Not part of the initial build.** The default path for CI/CD is external — Jenkins, ArgoCD, or whatever the organization already runs — integrated through exactly two seams: an outbound signed webhook and an inbound generic commit-status API (§4.2a). Git Service, Review Service, and every other core container ship without this component existing at all.

This design is kept — not deleted — because "build our own pipeline engine" is a real future option, not a maybe-someday idea: teams sometimes outgrow external CI/CD (wanting pipeline state inside the platform's own UI, or native ephemeral per-job Kubernetes runners without a JVM dependency for Jenkins). If that day comes, it plugs into the exact same `MR_STATUS_CHECK` rows the Merge Gate already reads (§4.4), so nothing else in the platform needs to change. See Phase 6, §8.

```mermaid
C4Component
  title Component View — Pipeline Engine & CI Controller (Optional, Phase 6)

  Container_Boundary(pe, "Pipeline Engine") {
    Component(trigger, "Trigger Listener", "Rust", "Subscribes to RepositoryUpdated / schedule / webhook / manual events")
    Component(dsl, "Pipeline DSL Parser", "Rust, serde_yaml + custom validation", "Parses definition into a typed DAG")
    Component(sched, "DAG Scheduler", "Rust", "Resolves stage/job dependencies, fan-out/fan-in")
    Component(topic, "Job Trigger Topic", "Kafka protocol (rdkafka)", "At-least-once JobQueued events")
    Component(claim, "Job Claim Table", "Postgres, FOR UPDATE SKIP LOCKED", "Transactional claim — dedupes Kafka's at-least-once redelivery")
    Component(state, "Pipeline State Store", "Postgres")
  }

  Container_Boundary(rn, "CI Controller") {
    Component(ctrl, "Controller", "Rust, kube-rs", "Consumer-group member; claims a job row, then creates the Pod for it")
    Component(execK8s, "Kubernetes Job Executor", "kube-rs — Job/Pod spec per pipeline job", "The only execution path: every job runs as an ephemeral, namespaced Kubernetes Job")
    Component(watcher, "Pod Watcher", "kube-rs watch API", "Streams logs, observes completion/failure, applies timeouts")
    Component(artifacts, "Artifact Uploader", "Rust")
  }

  Rel(trigger, dsl, "")
  Rel(dsl, sched, "")
  Rel(sched, topic, "publishes JobQueued")
  Rel(sched, state, "persists pipeline/job state")
  Rel(ctrl, topic, "consumer group, at-least-once delivery")
  Rel(ctrl, claim, "claims job row before acting (idempotency boundary)")
  Rel(ctrl, execK8s, "creates Job/Pod (user-supplied container image)")
  Rel(execK8s, watcher, "")
  Rel(watcher, artifacts, "uploads on completion")
  Rel(watcher, state, "reports status back")
```

> **Why Kubernetes-only, no Docker socket:** every platform service already runs in Kubernetes, so giving the CI Controller a Docker/Podman socket would mean either mounting the host daemon into a pod (a well-known container-escape risk) or running Docker-in-Docker. Neither is necessary — a Kubernetes `Job` *is* "run this container image, once, to completion," which is exactly what a CI step needs, with the cluster's own scheduler, resource quotas, and network policies applied for free. Operationally this plays the role Jenkins agents play (a controller dispatches work to ephemeral executors) — which is exactly why, until this component is actually needed, Jenkins itself is a perfectly good stand-in rather than something to rebuild prematurely. Untrusted workloads (e.g., pipelines triggered from public forks) would get stronger isolation later via a `runtimeClassName` backed by **Kata Containers** — still an ordinary Kubernetes Job from the controller's point of view, no bespoke VM-executor code required (see Phase 4, §8).

#### Storage Abstraction

```mermaid
C4Component
  title Component View — Storage Abstraction (two access patterns, two traits — §4.9)

  Container_Boundary(sa, "Storage Abstraction") {
    Component(repostorage, "RepositoryStorage trait", "Rust", "Git HOT PATH: repo_dir / open_pack (mmap) / range reads — POSIX semantics")
    Component(blobtrait, "BlobStore trait", "Rust", "COLD/LARGE: streaming get/put + presigned URLs — LFS, artifacts, caches")
    Component(opendalop, "OpenDAL Operator", "apache/opendal crate", "Backs BlobStore only — one driver, ~30 backends, no bespoke connector code")
  }

  System_Ext(posix, "POSIX Filesystem\n(local NVMe or CephFS/NFS)")
  System_Ext(s3, "S3 / MinIO / Ceph RGW")
  System_Ext(azure, "Azure Blob")
  System_Ext(gcs, "Google Cloud Storage")

  Rel(repostorage, posix, "opens repo dirs, mmaps packs — NEVER an object store")
  Rel(blobtrait, opendalop, "delegates")
  Rel(opendalop, s3, "")
  Rel(opendalop, azure, "")
  Rel(opendalop, gcs, "")
```

> **The hot git path and blob storage need opposite things — so they get separate traits (§4.9).** Git object access is thousands of small random reads plus mmap'd packfiles during graph traversal and pack generation; object-store per-object latency makes that unusably slow, which is exactly why GitHub (DGit/Spokes), GitLab (Gitaly), and Bitbucket all serve git from a POSIX filesystem, not S3. So **`RepositoryStorage` is filesystem-backed** (local NVMe, CephFS/NFS for a small or shared deployment, or a backend exposing independent in-region copies with quorum for the target-availability profile). **`BlobStore` is where OpenDAL earns its keep** — LFS blobs, CI artifacts, and caches are large, write-once, and latency-tolerant, the pattern object stores are built for. **[OpenDAL](https://github.com/apache/opendal)** abstracts ~30 backends behind one operator API (Apache-governed, production-proven), so `BlobStore` stays backend-agnostic without hand-writing an S3/Azure/GCS client — it's just applied to the right layer.

The failure-domain hierarchy is explicit: **node → availability zone → region →
inter-region**. A node or zone failure must be handled inside the region by
choosing a healthy repository copy and keeping confirmed writes durable on more
than one independent storage node. The region boundary is the hand-off to the
single-write-region/read-replica design in §4.7; inter-region replication is
asynchronous and is not a substitute for intra-region redundancy. A shared
filesystem remains a valid small-deployment profile, but it is not by itself
evidence that the target-availability profile survives loss of one storage
failure domain.

#### Review & Collaboration Service

Pull/merge requests, review, and merge execution are core product surface — not a plugin, and not something bolted onto Git Service. It's its own container, and it treats `GitBackend` exactly the way Pipeline Engine does: as a leaf it calls into, never a peer it embeds logic inside.

```mermaid
C4Component
  title Component View — Review & Collaboration Service

  Container_Boundary(review, "Review & Collaboration Service") {
    Component(mr, "Merge Request Lifecycle", "Rust", "open / update / close / merge, draft state, linked issues")
    Component(diff, "Diff Engine", "gix::diff + similar crate", "Tree diff via GitBackend; line/word-level rendering for the UI")
    Component(mergeexec, "Merge Executor", "git binary at launch → gitoxide", "merge-base, three-way merge, squash/rebase, commit creation — via GitBackend (§6)")
    Component(reviewers, "Reviewer & Approval Tracking", "Rust", "required approvals, CODEOWNERS-style routing")
    Component(statusapi, "Check Run API", "Rust, axum", "Inbound: POST/PATCH /repos/{id}/commits/{sha}/check-runs {context, status, conclusion, details_json, annotations[]} — the sole integration point external CI/CD posts to")
    Component(checks, "Check Run Store", "Rust", "context/status/conclusion + structured details_json + file/line annotations — source-agnostic, keyed by commit SHA")
    Component(autocomment, "Failure Summary Poster", "Rust", "On conclusion=failure, drafts a PR/commit comment from details_json via Discussion Threads")
    Component(comments, "Discussion Threads", "Rust", "inline (file + line + commit anchor) and general comments")
    Component(gate, "Merge Gate", "Rust", "evaluates branch protection — approvals + checks (for the MR's head commit) + no conflicts — before allowing merge")
  }

  ContainerDb(pg, "Metadata Store", "Postgres", "MERGE_REQUEST, MR_REVIEW, MR_COMMENT, MR_STATUS_CHECK, CHECK_ANNOTATION")
  Container(gitsvc, "Git Service", "Rust, gitoxide", "")
  System_Ext(cicd, "External CI/CD", "Jenkins / ArgoCD / other")
  Container(authz, "Authorization Service", "casbin-rs", "")

  Rel(mr, pg, "persists MR state")
  Rel(diff, gitsvc, "reads trees/commits")
  Rel(mergeexec, gitsvc, "merge-base, merge, create_commit, update_ref")
  Rel(cicd, statusapi, "POSTs/PATCHes check runs incl. structured details + annotations", "REST")
  Rel(statusapi, checks, "writes, keyed by commit SHA")
  Rel(checks, autocomment, "conclusion=failure triggers")
  Rel(autocomment, comments, "posts summary comment")
  Rel(gate, reviewers, "reads approval state")
  Rel(gate, checks, "reads required checks for the MR's head commit")
  Rel(gate, authz, "confirms merge permission + branch protection policy")
  Rel(gate, mergeexec, "authorizes merge execution")
  Rel(comments, pg, "persists threads")
```

> **Merge execution follows the same two-layer rule as transport (§6).** Diffing is well covered by gitoxide's diff machinery and runs in-process from day one. Three-way merge — conflict detection, merge-base resolution across criss-cross histories — is a newer path in `gitoxide`, so **launch merge on the `git` binary** (complete and correct, invoked via `GitBackend`) and migrate to gitoxide's merge machinery once P2-T1a confirms it's ready. No libgit2, and no betting a headline feature on gitoxide's least-proven surface — the `git`-binary baseline makes merge a schedule question, not an architecture risk.
>
> **Check runs are keyed by commit SHA, not by MR, and carry more than pass/fail.** A SHA can be the head of several MRs, or none — statuses belong to the commit, and Merge Gate simply looks them up for whatever the MR's current head commit is. `details_json` (a free-form structured blob: test report summary, coverage delta, a log URL) and per-file/line `annotations` (GitHub-Checks-style) mean a failed Jenkins build can push back *why* it failed, not just that it did; `Failure Summary Poster` turns that into a comment automatically so a developer sees the failure reason on the PR without following a link out to Jenkins. This closes the "external CI/CD is an uncoordinated system of record" gap (§9) by design rather than leaving it as a known limitation — Jenkins/ArgoCD stay the system of record for *how* a build ran, but the platform now always has enough to explain *what happened* inline. Source-agnosticism is preserved: `checks` still never assumed an internal pipeline engine, so this is exactly as cheap for Jenkins/ArgoCD as it would be for an in-house engine (Phase 6). Commit/branch metadata indexing, commit comments, and external task-tracker linking are a related but separate concern, covered in §4.8.

### 3.4 Level 4 — Code (key traits)

These are the traits that the compiler uses to enforce §2's decoupling rules — a `git` crate that only sees `GitBackend`, `RepositoryStorage`, and `BlobStore` structurally cannot reach into `auth` or `metadata`.

```rust
// crates/git/src/lib.rs — knows: refs, packs, protocol, object graph. Nothing else.
//
// P1-1 note (2026-07-27): Phase 0's actual transport — a full CGI pass-through
// to `git http-backend`, which negotiates the smart-HTTP protocol itself as a
// black box — cannot be decomposed into typed `upload_pack`/`receive_pack`
// calls without a real protocol-v2 implementation (a genuine later-phase
// migration, §6's "adopted incrementally behind GitBackend"). `create_repo`
// and `list_refs`/`update_ref` are real (git-init subprocess; gix, extending
// the P0-7 read spike). Everything below marked "not yet implemented" returns
// a clear typed error rather than a silent stand-in, tagged with the task
// that's expected to build it for real.
#[async_trait]
pub trait GitBackend: Send + Sync {
    async fn create_repo(&self, id: RepoId) -> Result<()>;
    async fn create_repo_as_fork(&self, id: RepoId, network_root: RepoId) -> Result<()>; // implemented, P1-8 — objects/info/alternates + ref seeding, see §4.6
    async fn list_refs(&self, id: RepoId) -> Result<Vec<Ref>>;
    // Idempotent: if `name` is already at `new`, returns Ok(()) rather than a CAS-conflict
    // error — absorbs duplicate delivery from stateless, non-sticky routing (§4.3) without
    // requiring any per-repo lock.
    async fn update_ref(&self, id: RepoId, name: &str, old: Oid, new: Oid) -> Result<()>;
    async fn upload_pack(&self, id: RepoId, wants: &[Oid], haves: &[Oid]) -> Result<PackStream>; // not yet implemented — real protocol-v2 negotiation, tracked under §6's gitoxide-transport migration
    async fn receive_pack(&self, id: RepoId, pack: PackStream) -> Result<Vec<RefUpdate>>; // not yet implemented — same as upload_pack

    // Review & merge primitives — still pure git plumbing, no policy, used by review-service.
    // implemented, P2-3 — gix's own tree-diff walk (blob-diff feature, rewrite/rename/copy
    // detection included) for the structural half, `similar` for line-level hunks on non-binary
    // content. In-process, no subprocess — the read-shaped operation §6 names gitoxide as the
    // right engine for; verified against a real `git diff --name-status -M` reference oracle.
    //
    // `budget` added by `bounded-diff-budget` (REQ-OPS-010, found live 2026-09-16: an
    // unbounded diff between branches with a large differing tree -- 52k+ vendored files --
    // drove one dogfood request's RSS from 1.1 GB to 13.3 GB). Charged from each blob's
    // object header (`gix`'s `find_header`, no content read) before any line hunk is built,
    // not after -- the bound is on what gets materialized, not a truncation of what already
    // was. The returned `TreeDiff::truncated` (and per-file `FileChange::truncated`) is a
    // real, distinct signal from "no hunks because nothing changed": callers MUST NOT treat
    // empty `hunks` alone as "no content changes." `DiffBudget::unlimited()` opts a caller
    // out explicitly and visibly, rather than leaving "no bound" the silent default it used
    // to be.
    async fn diff_tree(&self, id: RepoId, from: Oid, to: Oid, budget: DiffBudget) -> Result<TreeDiff>;
    // implemented, `bounded-diff-budget` task 2.2 (REQ-OPS-011) — the paths-and-kind-only
    // sibling `diff_tree` above has no way to express without still charging a per-file
    // object-header read for the budget check: a caller that only needs *which paths
    // changed and how* (CODEOWNERS routing, an MR's conflicting-paths flag, cold-start
    // backfill) pays nothing at all for content, not even a header. Returns `PathChange`
    // (no `is_binary`/`hunks` fields at all, by design -- a reused `FileChange` with those
    // left at their zero values would read as "known false/empty" rather than "never asked").
    async fn diff_tree_paths(&self, id: RepoId, from: Oid, to: Oid) -> Result<Vec<PathChange>>;
    // implemented, P2-5 — added to the sketch here: reads one file's raw bytes out of the tree
    // `commit_or_tree` resolves to, via gix's in-process tree lookup (same read-shaped,
    // gitoxide-appropriate operation diff_tree is). Ok(None) when the path doesn't exist — its
    // first caller (apps/server::codeowners) reads a repo's CODEOWNERS file, which is the normal
    // "doesn't exist" case, not an error.
    async fn read_blob_at_path(&self, id: RepoId, commit_or_tree: Oid, path: &str) -> Result<Option<Vec<u8>>>;
    // implemented, P2-6 — added to the sketch here: every commit reachable from `include` but not
    // `exclude`, full metadata, via gix's in-process rev_walk/with_hidden (same read-shaped
    // operation as diff_tree/read_blob_at_path). The commit/branch indexer's own primitive.
    async fn commit_log(&self, id: RepoId, exclude: Option<Oid>, include: Oid) -> Result<Vec<CommitInfo>>;
    // implemented, P2-6 — added to the sketch here: the short branch name HEAD points to, or
    // Ok(None) if detached/unborn (both real, ordinary states). Lets BRANCH_METADATA's
    // "default-branch flag" be computed for real instead of left permanently false.
    async fn resolve_head(&self, id: RepoId) -> Result<Option<String>>;
    // implemented, P1-7 (ahead of its originally-guessed Phase 2 owner) — real gix ancestry;
    // `quarantine`, when given, is pre-receive's own GIT_OBJECT_DIRECTORY/
    // GIT_ALTERNATE_OBJECT_DIRECTORIES, forwarded so this can resolve objects
    // receive-pack has quarantined and not yet migrated into the repo's
    // permanent object store (Finding 1, 2026-07-30 review — §4.4a's P1-7 block)
    async fn merge_base(&self, id: RepoId, a: Oid, b: Oid, quarantine: Option<QuarantineObjectDirs>) -> Result<Oid>;
    // implemented, P2-0 (git binary at launch, §6) — `git merge-tree --write-tree`, no
    // checkout/index/working-tree. Only MergeStrategy::Ort is supported (the modern
    // --write-tree mode has no selectable legacy "recursive" strategy); Recursive is a
    // real NotImplemented, not silently downgraded.
    async fn merge_trees(&self, id: RepoId, base: Oid, ours: Oid, theirs: Oid, strategy: MergeStrategy) -> Result<MergeResult>;
    // implemented, P2-0 — `git commit-tree`; does not touch any ref itself. A "squash merge"
    // needs no separate method — it's this same call with a single-element `parents` (`ours`
    // only), fed the tree `merge_trees` already produced (P2-2).
    async fn create_commit(&self, id: RepoId, tree: Oid, parents: &[Oid], author: Signature, message: &str) -> Result<Oid>;
    // implemented, P2-2 — added to the sketch here (not present when this trait was first
    // drafted): replays each commit in `upstream..branch_tip` onto `onto`, oldest first, each
    // step its own `merge_trees(base = that commit's own parent, ours = growing tip, theirs =
    // that commit)` — the same primitive a plain merge uses, applied per-commit. Stops at the
    // first conflicting commit (no continuation/resolution support); rejects a merge commit
    // mid-range rather than guessing a parent.
    async fn rebase(&self, id: RepoId, onto: Oid, upstream: Oid, branch_tip: Oid) -> Result<RebaseOutcome>;
    // implemented, P2-4 — added to the sketch here: `git fetch <source-repo-path> <source_ref>:<dest_ref>`
    // run against the target's bare repo, a same-host internal object transfer (not `fetch_from_remote`,
    // which is for genuinely external remotes). The missing half of §4.6's alternates-only fork sharing —
    // a fork's alternates let it see its network root's objects, never the reverse — needed so a
    // cross-fork merge request's source tip becomes a real, resolvable object inside the target's own
    // store before `merge_base`/`merge_trees` (both scoped to one RepoId) can run against it.
    async fn import_ref(&self, target_id: RepoId, source_id: RepoId, source_ref: &str, dest_ref: &str) -> Result<Oid>;

    // Client-side operations (fork-sync + mirror-service). gitoxide's client fetch is mature
    // (cargo ships it); client push may ride the git binary until gitoxide's is proven (§6).
    // The same two methods serve both fork-sync and mirror-service; the caller decides the remote.
    async fn fetch_from_remote(&self, id: RepoId, remote_url: &str, creds: RemoteCredentials) -> Result<FetchReport>; // not yet implemented — P1-8 fork-sync / P3-T7 mirror-service
    async fn push_to_remote(&self, id: RepoId, remote_url: &str, creds: RemoteCredentials, refspecs: &[RefSpec]) -> Result<PushReport>; // not yet implemented — P3-T7 mirror-service
}

// crates/storage/src/lib.rs — TWO traits, because git's hot path and blob storage are
// physical opposites (§4.9). Neither knows anything about git semantics or auth.

// (a) RepositoryStorage — the git HOT PATH. POSIX-filesystem semantics: gitoxide needs to
// open a repo directory, mmap packfiles, and issue small range reads during graph walks.
// Backed by local NVMe (single node) or CephFS/NFS (shared cluster). NEVER S3 — object-store
// per-object latency makes commit-graph traversal and pack generation unusably slow.
#[async_trait]
pub trait RepositoryStorage: Send + Sync {
    fn repo_dir(&self, id: RepoId) -> PathBuf;                     // gitoxide opens this directly
    async fn open_pack(&self, id: RepoId, name: &str) -> Result<Mmap>;          // mmap, not owned Bytes
    async fn read_object_range(&self, id: RepoId, key: &str, r: Range<u64>) -> Result<Bytes>;
    async fn write_object(&self, id: RepoId, key: &str, data: &[u8]) -> Result<()>;
    async fn list_objects(&self, id: RepoId, prefix: &str) -> Result<Vec<String>>;
}

// (b) BlobStore — COLD, LARGE, write-once: LFS blobs, CI artifacts, caches. THIS is where
// OpenDAL/S3/Azure/GCS fits. Streaming (never load a multi-GB object into memory) + presigned
// URLs so clients pull large blobs straight from the object store, not proxied through our pods.
#[async_trait]
pub trait BlobStore: Send + Sync {
    async fn get_stream(&self, key: &str) -> Result<ByteStream>;
    async fn put_stream(&self, key: &str, body: ByteStream) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
    async fn stat(&self, key: &str) -> Result<ObjectMeta>;
    async fn presign_get(&self, key: &str, ttl: Duration) -> Result<Url>;
    async fn presign_put(&self, key: &str, ttl: Duration) -> Result<Url>;
}

// crates/storage/src/lib.rs — forks need no new trait; a decorator over RepositoryStorage,
// mirroring git's own objects/info/alternates: read misses fall through to the network root.
//
// Real shape (P1-8, corrected 2026-07-30 — Finding 8, cross-architecture review): ONE inner
// storage instance, not two — every repo (fork or not) resolves through the same `inner`, and
// fork-ness is a marker FILE in the repo's own directory, not a second storage handle. This is
// what lets `apps/server`'s composition root wrap `AppState.storage` once, unconditionally, for
// every repository, without ever asking "is this repo a fork" itself — a non-fork repo simply
// has no marker, so the fallback path never triggers. See §4.6 for the full reasoning.
pub struct ForkAwareRepositoryStorage<S> { inner: S }

#[async_trait]
impl<S: RepositoryStorage> RepositoryStorage for ForkAwareRepositoryStorage<S> {
    async fn read_object_range(&self, id: RepoId, key: &str, r: Range<u64>) -> Result<Bytes> {
        match self.inner.read_object_range(id, key, r.clone()).await {
            Ok(bytes) => Ok(bytes),
            Err(e) => match self.fork_network_of(id).await {
                Some(network_root) => self.inner.read_object_range(network_root, key, r).await, // like git alternates
                None => Err(e),
            },
        }
    }
    // write_object never redirects — a fork must only ever write new objects into its own
    // store, exactly git's own objects/info/alternates idea; repo_dir doesn't redirect either.
    // fork_network_of reads storage::FORK_NETWORK_MARKER_FILE from the repo's own directory —
    // filesystem-local, never queries metadata/Postgres (§4.1's forbidden edge).
}

// crates/auth/src/lib.rs — knows: credentials, claims. Nothing about git or storage.
#[async_trait]
pub trait IdentityProvider: Send + Sync {
    // The enterprise path (§3.3): Keycloak already made the auth decision and
    // signed the token: this verifies that signature (against a cached/rotating
    // JWKS) and maps its claims onto our own `Claims` shape. Added 2026-07-27
    // (P1-1) once extracting Phase 0's JwtVerifier out of `apps/server` showed
    // `authenticate`/`refresh` don't fit this path at all — they assume *we*
    // originate the auth decision from raw credentials, which is the
    // git-protocol path (PAT/SSH, §3.3) below, not this one.
    async fn verify_token(&self, token: &str) -> Result<Claims>;

    // The git-protocol path (§3.3): PAT-over-HTTPS (P1-3) clients that
    // can't do a browser OIDC redirect authenticate with raw credentials
    // (a principal + secret to compare) and we self-issue the resulting
    // `Claims`.
    async fn authenticate(&self, creds: Credentials) -> Result<Claims>;

    // SSH pubkey (P3-T6, done 2026-08-13) — deliberately its OWN method,
    // not folded into `authenticate` above: `Credentials{principal,
    // secret}` is a password-comparison shape, and there's no secret to
    // compare here. `russh` itself already cryptographically verified the
    // client holds the matching private key before this is ever called;
    // its only job is "is this fingerprint registered, and to whom" —
    // matching, not verifying.
    async fn authenticate_ssh_key(&self, fingerprint: &str) -> Result<Claims>;

    async fn refresh(&self, token: &RefreshToken) -> Result<Claims>;
    async fn user(&self, claims: &Claims) -> Result<UserProfile>;
}

// crates/metadata/src/lib.rs — knows: rows. Never git blobs.
#[async_trait]
pub trait MetadataRepository: Send + Sync {
    // Added 2026-07-27 (P1-1): Phase 0's repo-creation API needed this from
    // day one, and the trait was missing it — the row a repo needs the
    // moment `GitBackend::create_repo` succeeds on disk.
    async fn create_repository(&self, slug: RepoId, disk_path: &str) -> Result<Repository>;
    async fn get_repository(&self, id: RepoId) -> Result<Repository>;
    async fn list_permissions(&self, id: RepoId) -> Result<Vec<Permission>>;
    async fn cas_update_ref(&self, id: RepoId, name: &str, old: Oid, new: Oid) -> Result<()>;
    // Added P1-8 (missing from this sketch until Finding 8, 2026-07-30 review). Separate
    // methods rather than parameters bolted onto create_repository/get_repository — every
    // existing non-fork call site would otherwise need touching for a feature that's optional
    // per repository. list_fork_network matches `id = network_id OR fork_network_id =
    // network_id`, not a recursive walk up fork_parent_id chains — see §4.6.
    async fn create_fork_repository(&self, id: RepoId, path: RepoPath, org_id: Option<Uuid>, disk_path: &str, fork_parent_id: RepoId, fork_network_id: RepoId) -> Result<Repository>;
    async fn list_fork_network(&self, network_id: RepoId) -> Result<Vec<Repository>>;
}

// crates/secrets/src/lib.rs — knows: opaque ciphertext handles. Never what a
// secret is *for* (that's the caller's business, e.g. Mirror/Notification,
// §4.10). Trait defined 2026-07-27 (P1-1, carving the crate boundary); the
// KMS-envelope impl (P1-11) is the first real implementation — nothing in
// Phase 0 touched secrets, so there is nothing to extract, only the shape
// to pin ahead of that task.
#[async_trait]
pub trait SecretStore: Send + Sync {
    // Encrypts `plaintext` and stores only ciphertext (+ nonce, dek_id) —
    // returns the opaque id later callers resolve through, e.g. a
    // `MIRROR_CONFIG.credentials_secret_id` (§4.7).
    async fn put_secret(&self, plaintext: &[u8]) -> Result<SecretId>;
    // Decrypts and returns the plaintext for the duration of the caller's
    // operation only. Every call is a distinct, audited capability — an
    // `AUDIT_EVENT` per resolve, not per read of the ciphertext row (§4.10).
    async fn resolve(&self, id: SecretId) -> Result<SecretValue>;
    async fn delete_secret(&self, id: SecretId) -> Result<()>;
}

// crates/ci/src/lib.rs — OPTIONAL, Phase 6 only (§3.3, §8). Not part of the default workspace.
// Kept as a ready design: depends on git + metadata, never the reverse, and never required
// for Review Service's Merge Gate to function — that's the whole point of §4.2a.
#[async_trait]
pub trait PipelineExecutor: Send + Sync {
    async fn schedule(&self, def: PipelineDefinition, trigger: TriggerEvent) -> Result<RunId>;
    async fn job_status(&self, run: RunId, job: JobId) -> Result<JobStatus>;
}

// crates/plugin/src/lib.rs — knows: a load/unload lifecycle. Nothing about internals.
pub trait Plugin: Send + Sync {
    fn name(&self) -> &str;
    fn load(&mut self, ctx: &PluginContext) -> Result<()>;
    fn unload(&mut self) -> Result<()>;
}
```

---

## 4. Cross-Cutting Concerns

### 4.1 Crate Dependency Direction (the actual enforcement mechanism)

The README's core worry — "this makes enterprise features extremely difficult to implement later" — is solved here structurally: a crate simply cannot `use` what it doesn't depend on in `Cargo.toml`. `cargo-deny`'s ban-list (or a small custom `xtask` lint) can fail CI if `git` ever gains an edge toward `auth`, `metadata`, or `ci`.

```mermaid
flowchart LR
  common["common (errors, ids, tracing)"]
  storage["storage (RepositoryStorage FS + BlobStore/OpenDAL)"]
  secrets["secrets (SecretStore: Vault / KMS-envelope)"]
  metadata["metadata (MetadataRepository trait + sqlx)"]
  git["git (GitBackend, gitoxide)"]
  auth["auth (IdentityProvider, casbin)"]
  registry["registry"]
  cluster["cluster"]
  api["apps/server"]

  storage --> common
  secrets --> common
  metadata --> common
  git --> storage
  git --> common
  auth --> common
  auth --> metadata
  registry --> storage
  registry --> metadata
  cluster --> common
  review --> common
  review --> git
  review --> metadata
  mirror --> common
  mirror --> git
  mirror --> metadata
  mirror --> secrets
  api --> git
  api --> auth
  api --> registry
  api --> cluster
  api --> metadata
  api --> storage
  api --> secrets
  api --> review
  api --> mirror
```

**Forbidden edges, enforced in CI:** `git → auth`, `git → metadata`, `storage → *` and `secrets → *` beyond `common` (neither depends on anything domain-specific). Note that `review` — which owns the generic commit-status API external CI/CD posts to — depends only on `git` and `metadata`; it has **no dependency on any CI/CD-specific crate at all**, internal or external, because none needs to exist for Merge Gate to work (§3.3, §4.2a). The optional `ci`/`runner` crates from the deferred Pipeline Engine design (§3.3, Phase 6) are intentionally omitted from this default graph — they exist only if Phase 6 is ever built, and even then `ci → git` would be the only new edge, never the reverse. The Phase 7 `intelligence`/`agentgw` crates (§4.13) are likewise omitted here — when built, `intelligence → metadata` (+ event bus) is the only new dependency, and crucially there is **no `git → intelligence`** edge in either direction: the intelligence layer is a pure downstream consumer, so deleting it leaves the git platform unchanged. Only `apps/server` (the composition root) is allowed to depend on everything shown here.

### 4.2 Event-Driven Backbone

```mermaid
sequenceDiagram
  actor Dev
  participant GW as API Gateway
  participant Git as Git Service
  participant Bus as Event Bus (Kafka protocol)
  participant Search as Search Service
  participant Audit as Audit Service
  participant Notif as Notification Service

  Dev->>GW: git push (SSH / Smart HTTP)
  GW->>Git: receive-pack
  Git->>Git: unpack objects, CAS ref update
  Git-->>Bus: publish RepositoryUpdated{repo, ref, commit}
  Git-->>Dev: push accepted
  Bus-->>Search: RepositoryUpdated (reindex)
  Bus-->>Audit: RepositoryUpdated (append-only log)
  Bus-->>Notif: RepositoryUpdated (deliver any configured webhook — see §4.2a for CI/CD)
```

**Broker: Kafka protocol, not NATS.** The original NATS JetStream pick bundled a durable log, a work queue, and a KV store into one lightweight system — attractive for a v1, but it locks the deployment to one broker family. Standardizing on the **Kafka wire protocol** instead (client: `rdkafka`, bindings to `librdkafka` — the same client used by every major Kafka ecosystem tool) means the initial deployment can run **Redpanda** (Kafka-protocol-compatible, no ZooKeeper/JVM, much lighter to operate than Apache Kafka) and later move to Kafka itself, WarpStream, or another compatible broker without touching platform code — exactly the flexibility asked for.

Kafka doesn't give per-message ack/nack the way NATS did — any consumer that *acts* on a message (not just re-displays state, like Search does) needs its own idempotency boundary, because a crashed or rebalancing consumer can see the same message twice. §4.2a shows this pattern applied to webhook delivery (the actual default path to CI/CD); the optional Pipeline Engine design (§3.3, Phase 6) shows the same pattern applied to job dispatch, for if that component is ever built.

**Poison-message handling is mandatory for every bus consumer, not just webhooks.** A single malformed or unprocessable event must never wedge a consumer group — without a dead-letter path, one bad `RepositoryUpdated` halts the search indexer, the commit indexer, and audit indefinitely, since the offset can't advance past it. Every consumer therefore follows the same rule: attempt-with-bounded-retry, then route the failing message to a dead-letter topic (`<topic>.dlq`) with the failure reason and original offset, commit the offset, and continue. The DLQ is drained by an admin-triggered replay once the bug is fixed — the same operational shape as the webhook dead-letter path (§4.2a), applied uniformly. This is a first-class requirement in the Phase 1 audit/eventing work (P1-T8), not later hardening.

**Implemented (P1-12), 2026-08-11.** `apps/server::dlq::run_with_dlq` is the one reusable wrapper every consumer builds on: a generic handler returns `Handled`/`Poison(reason)`/`Retry(reason)`, `Poison` dead-letters immediately (retrying a payload that can never parse just reproduces the identical failure), `Retry` is retried up to a bounded count before dead-lettering, and the offset is committed explicitly exactly once per message — only after it's `Handled` or on the DLQ — never on an auto-commit timer, which is what actually prevents the "offset can't advance past it" failure mode this section names. `policy_relay` (P1-6's `PolicyChanged` consumer, shipped ahead of this task) is retrofitted onto it, closing the 2026-07-29 review's Finding 10. `log_consumer` (P0-5) is the wrapper's remaining intended adopter (P1-14's webhook notifier, below, is now a second real user).

**Implemented (P1-13), 2026-08-11 — the audit service.** `apps/server::audit::spawn_consumer` subscribes to every topic named in a new shared `events::ALL_DOMAIN_EVENT_TOPICS` list (the same list `EventProducer::new` provisions from, so the two can't silently drift), running on `dlq::run_with_dlq` like every consumer since P1-12. `GET /audit-events` (keyset-paginated on `occurred_at`, optionally filtered by `event_type`) is the query API; access control is authentication only — there is still no platform-superuser authority in this system (this section's own bootstrap note already named that as deliberately deferred), and audit events aren't scoped to a single repo or org the way most other REST resources are, so there is no `Resource` variant to check them against.

**One real, deliberate divergence from this section's own ER sketch, worth naming rather than quietly working around:** `AUDIT_EVENT` here has no `repository_id`/`user_id` columns, even though the ER diagram elsewhere in this document shows `REPOSITORY ||--o{ AUDIT_EVENT` and `USER ||--o{ AUDIT_EVENT`. The real `audit_event` table stores `{event_type, payload, occurred_at}` — the topic name and the domain event's raw JSON, verbatim, nothing typed per event. Two reasons: (1) not every domain event that exists today is repo- or actor-scoped (`PolicyChanged` has no `repo_id`; **none** of the three domain events shipped so far carry a "who did this" subject at all — that's a gap in the events themselves, not something this task could paper over), and (2) a typed, foreign-keyed row shape would need its own schema migration every time a new domain event shipped, which is exactly the coupling an audit trail — "what happened, when, verbatim" — shouldn't have. This is a real, load-bearing scope limit: today's audit trail answers "what events fired and when," not yet "who did this to which repository." Closing that requires domain events to carry actor identity first, which is a deeper, pre-existing gap this task surfaces rather than invents.

### 4.2a External CI/CD Integration (Jenkins, ArgoCD, or other)

The default answer to "how does CI/CD work" is: **it doesn't live here.** The platform exposes exactly two seams, and anything on the other end of them — Jenkins, ArgoCD, CircleCI, a bash script in cron — is equally valid. Nothing platform-side knows or cares which one is in use.

1. **Outbound:** Notification Service delivers an HMAC-signed HTTP POST (`hmac` + `sha2` crates, same shape as a GitHub/GitLab webhook) to any URL registered against a repository, whenever a relevant domain event crosses the bus (`RepositoryUpdated`, `MergeRequestOpened`, `MergeRequestUpdated`, tag creation, ...).
2. **Inbound:** Review Service's **Check Run API** (§3.3) accepts `POST`/`PATCH /repos/{id}/commits/{sha}/check-runs {context, status, conclusion, details_json, annotations[]}` from any caller holding valid repo credentials — not just a bare pass/fail, but a structured payload a failed build can use to explain itself. Merge Gate reads these rows generically — it has no idea, and doesn't need one, whether Jenkins or ArgoCD sent them.

```mermaid
sequenceDiagram
  actor Dev
  participant Git as Git Service
  participant Bus as Event Bus
  participant Notif as Notification Service
  participant Jenkins as Jenkins
  participant Review as Review Service (Check Run API)

  Dev->>Git: git push
  Git-->>Bus: publish RepositoryUpdated
  Bus-->>Notif: RepositoryUpdated
  Notif->>Jenkins: signed webhook POST (Generic Webhook Trigger plugin)
  Jenkins->>Git: git fetch (PAT or deploy key, HTTPS/SSH)
  Jenkins->>Jenkins: run build/test job — fails
  Jenkins->>Review: POST .../check-runs {context: "jenkins/build", status: "completed", conclusion: "failure", details_json: {summary, failed_tests, log_url}, annotations: [{file, line, message}]}
  Review->>Review: conclusion=failure -> auto-draft PR/commit comment from details_json
  Review-->>Dev: MR shows a red check from Jenkins, plus a comment explaining what failed and where
```

```mermaid
sequenceDiagram
  actor Dev
  participant Git as Git Service
  participant Bus as Event Bus
  participant Notif as Notification Service
  participant Argo as ArgoCD
  participant Review as Review Service (Check Run API)

  Dev->>Git: git push (Helm/Kustomize manifests)
  Git-->>Bus: publish RepositoryUpdated
  Bus-->>Notif: RepositoryUpdated
  Notif->>Argo: webhook POST (ArgoCD's native webhook endpoint)
  Argo->>Git: git fetch (read-only deploy key)
  Argo->>Argo: diff desired vs. live cluster state, sync
  Argo->>Review: POST .../check-runs {context: "argocd/deploy", status: "completed", conclusion: "success", details_json: {app, revision}, target_url}
```

A few things fall out of this that are worth being explicit about:

- **Access for CI/CD is just another identity-path credential** — a machine-scoped PAT or SSH deploy key (§3.3, Identity & Authorization), read-only unless the job needs to push (a tag, a generated changelog commit). No special "CI user" concept exists.
- **`MR_STATUS_CHECK` never assumed an internal pipeline** (§4.4) — its only foreign key to `PIPELINE_RUN` is optional, populated only if Phase 6 is ever built. Merge Gate's logic doesn't change either way, and neither does the Check Run API's contract.
- **Webhook delivery is now load-bearing, not a nicety.** With no fallback polling, a dropped webhook means a CI/CD run silently never starts. Notification Service needs retry-with-backoff, a dead-letter path for deliveries that exhaust retries, and an admin-visible delivery log (mirroring how GitHub/GitLab expose webhook delivery history) so a misconfigured Jenkins URL is diagnosable rather than a silent gap.

**Implemented (P1-14), 2026-08-11.** `apps/server::webhooks` — `POST`/`GET /repos/{id}/webhooks` (admin CRUD, `admin` on the repo required), `DELETE /repos/{id}/webhooks/{webhook_id}`, and `GET /repos/{id}/webhooks/{webhook_id}/deliveries` (the admin-visible delivery log). Delivery itself is a third real adopter of P1-12's `dlq::run_with_dlq`, subscribed to `RepositoryUpdated` — the only domain event this list actually names that exists yet; `MergeRequestOpened`/`MergeRequestUpdated`/tag creation are Phase 2+ events this consumer will need to also subscribe to once they exist, not placeholders built ahead of them now.

- **The signing secret is a real `SecretStore` handle**, resolved fresh on every delivery attempt — the first real caller of P1-11's `KmsEnvelopeSecretStore`, which named exactly this ("mirror/webhook creds") as its motivating use case ahead of ever having one.
- **`hmac`/`sha2` sign the raw event payload bytes**, `X-Hub-Signature-256: sha256=<hex>` — GitHub/GitLab's own header, so an existing receiver implementation needs no platform-specific verification logic (`scripts/webhook-receiver-example.py` is a minimal reference receiver, doc'd in `README.md`).
- **Delivery-row idempotency across retries.** `webhook_delivery`'s natural key is `(webhook_config_id, repo, ref_name, old_oid, new_oid)` — the same fields that already identify one real push (`RepositoryUpdated`/`outbox`) — so a retried delivery attempt (the DLQ wrapper's own bounded retry) upserts the same row rather than creating a new one; a config already `delivered` for a given push is skipped on a later attempt rather than redelivered.
- **`dlq::run_with_dlq` gained an `attempt: u32` parameter** to support this task's need to know "is this my last chance" — a handler that wants to record its own terminal state (here: a `webhook_delivery` row moving to `dead_lettered`) on the same attempt the wrapper is about to give up on, not react to it after the fact from outside. Every existing handler (`policy_relay`, `audit`) ignores the new parameter.
- **Chaos-tested for real, both directions the DoD names**: a real local HTTP receiver 500s the first two deliveries then 200s, and the delivery log shows `delivered` after exactly 3 attempts with every one of those 3 real requests carrying a valid HMAC signature (verified receiver-side, from the secret alone, independent of the retry mechanism); a receiver that always 500s produces a `dead_lettered` row and the underlying Kafka message also lands on `webhook-deliveries.dlq`. Both chaos paths verified by breaking (the retry mechanism, and the signing itself) — see `tasks/phase-1-context.md`.
- **This is the bidirectional connection, made concrete.** Push triggers Jenkins (outbound); Jenkins reports back — including *why* it failed, via `details_json` and `annotations`, not just a state flag — through the same Check Run API regardless of whether the news is good or bad (inbound). Nothing about this loop requires the platform to embed Jenkins or know its internals.
- **Building the optional in-house Pipeline Engine (Phase 6, §3.3) only makes sense if this stops being enough** — e.g., wanting pipeline state inside the platform's own UI, or native ephemeral Kubernetes runners without Jenkins' JVM footprint. Until then, this two-seam integration is the whole CI/CD story.

**Inbound half — Check Run API implemented 2026-08-12 (P2-8).** `crates/metadata::check_run` owns `mr_status_check`/`check_annotation` (`UNIQUE(repo_id, sha, context)`, the real business key this section already names — "keyed by commit SHA"); `apps/server::check_runs` owns authorization (`write`, the exact "just another identity-path credential" this section argues for — no special CI-user concept) and the REST surface: `GET /repos/{id}/commits/{sha}/check-runs` (list), `POST`/`PATCH` (report — both verbs upsert on `(repo_id, sha, context)` identically, since the route this task's own DoD names carries no separate check-run id to distinguish "create" from "update" the way GitHub's real Checks API does). Each report replaces its own `annotations` wholesale, not appends — a build fixing 3 of 5 lint errors and re-reporting shows 2, not 5.

**Merge Gate implemented 2026-08-12 (P2-9).** `apps/server::merge_gate` is pure decision logic — no I/O — reading rows P2-4/P2-5/P2-8 already made real: `CheckState` (`Passing`/`Failing`/`Pending`/`Stale`/`NoChecks`, precedence `Failing` > `Stale` > `Pending`) aggregated from a commit's `mr_status_check` rows, and `evaluate(check_state, approvals_satisfied, has_conflict) -> GateDecision` — the full three-dimensional table the task's own DoD names, exhaustively tested (5 × 2 × 2 = 20 cells). Wired into `merge_requests::merge_merge_request` *before* any git work: approvals (`mr_review` + `branch_protection.required_approvals`) and checks (against the MR's **source**-branch tip — where a real CI system actually built and reported, not the target) are cheap Postgres reads checked first; a real merge conflict (the gate's third dimension) is P2-4's own pre-existing `merge_trees` rejection, not a second dry run — the same decision table, split across two points in the flow for the cost of computing "is there a conflict" exactly once. **Staleness policy**: a check stuck `queued`/`in_progress` past a 30-minute window (`STALENESS_WINDOW`, hardcoded — no per-repo config surface exists yet, a real named follow-up) surfaces as `Stale`, giving a caller an actionable reason instead of an indefinitely-green "pending."

**Failure Summary Poster implemented 2026-08-12 (P2-10).** `apps/server::failure_summary` is a pure `draft_failure_summary(&CheckRun) -> String` (no I/O, snapshot-tested against six fixture shapes) plus a best-effort `post_failure_summary`, called from `check_runs::report_check_run` whenever a report lands `status=completed, conclusion=failure` — posting through P2-7's own `commit_comment` surface (a check run and a commit comment are both already keyed by `(repo_id, sha)`, so no separate discussion-thread mechanism was needed, resolving this task's own "or a minimal one" fallback in favor of the surface that already existed). The drafted comment's `author_subject` is the check's own `context` (e.g. `"jenkins/build (auto)"`), so a reader can tell which CI job posted it without parsing the body. Posting is deliberately best-effort and never turns a successfully-recorded check into a `500` — proven by breaking the `completed && failure` guard directly: every non-failure report (`in_progress`, `completed`/`success`) correctly posts nothing.

**Jenkins reference integration implemented 2026-08-12 (P2-11).** A real Jenkins instance (`demo/jenkins/`, a custom image pre-baked with `generic-webhook-trigger`/`workflow-aggregator`/`credentials-binding`/`plain-credentials`), not a reference double — the user's explicit scope call, recorded in `tasks/phase-2-context.md` before implementation, per this section's own decomposition note that a double was an acceptable fallback. `scripts/setup-jenkins-demo.sh` provisions it against Jenkins' real REST API (two Secret Text credentials, a Pipeline job, one manual build to register the job's own declarative trigger — a genuine, well-known Jenkins limitation, not a workaround). `demo/jenkins/Jenkinsfile.example` is both the docs deliverable *and* the exact script the demo job runs (substituted from three placeholders, never hand-copied, so they can't drift): its `GenericTrigger` captures the webhook's raw, byte-exact POST body (`genericVariables: [[key: 'postContent', value: '$']]` — confirmed by reading the plugin's own source, `PostContentParameterResolver.resolveJsonPath` special-cases a bare `$` JSONPath to hand back the untouched request body, not a JSON-library re-serialization) and the `X-Hub-Signature-256` header, then a shell stage recomputes the HMAC with `openssl` and rejects a mismatch *before* anything is cloned — real verification, not a documented-but-unchecked property. Past that gate: clone with a real PAT, checkout the exact pushed sha, run the checked-out commit's own `build.sh` if it has one, and report a real check run whose `conclusion` is the build's real exit code. `demo/scenario_jenkins.sh` proves the full loop live — a passing push, a failing push (which also exercises P2-10's auto-comment for free, since it rides the same Check Run API), and a forged signature that Jenkins' own pipeline rejects, confirmed by reading the console log of the build the forged request actually triggered, not just asserting a 4xx from the delivery attempt.

**ArgoCD reference integration implemented 2026-08-12 (P2-12) — a reference double, not a real cluster, the user's own call.** Unlike P2-11, offered and chosen deliberately: this sandbox has no Kubernetes tooling at all (`kubectl`/`k3s`/`k3d`/`minikube`/`kind`, checked freshly rather than trusted from this task row's own earlier note), and a real GitOps sync needs a real cluster to reconcile into — the same class of environment substitution P1-10 made for NFS/`sshfs`, decided when the task was actually reached rather than assumed ahead of time. `scripts/argocd-reference-server.py` (the same two-tier reference-double shape as P2-7's task-tracker double) stands in for the sync-then-notify seam the task's own DoD cares about, honestly: real HMAC verification over the exact raw webhook body, a real `git clone` of the pushed commit via a real PAT, and a real check — every file under the repo's `manifests/` directory (ArgoCD's own real convention for what an Application tracks) must actually parse as YAML, the honest stand-in for "would be handed to `kubectl apply`" with no cluster to apply it *to*. That real pass/fail becomes the reported check run's real `conclusion`, context `argocd/sync`. No `target_url` is ever set — there is no real ArgoCD UI behind this double to link to, and fabricating one would contradict the whole point of an honestly-documented substitution. `demo/scenario_argocd.sh` proves the same three properties `scenario_jenkins.sh` does: a real success, a real failure (which also exercises P2-10's auto-comment for free), and a forged signature the double's own log confirms it rejected before ever cloning anything.

### 4.3 Concurrency Model: Fully Stateless Nodes, No Sticky Sessions

Every platform pod is interchangeable for **reads** — any node serves any clone, fetch, or API call, with no session affinity. **Writes to a single repository are serialised**, which is a real change from this section's earlier claim and the point of the re-justification below. The earlier version rested the whole argument on a Postgres ref CAS that the code never implemented (corrected 2026-07-28, §3.3: `receive-pack` writes refs itself while it owns transport). The stateless-node property survives, but it is now precise about what is stateless and what is coordinated:

Stateless request handling does not imply a single undifferentiated storage
domain. In the target-availability profile, the request node resolves a
repository placement and healthy copy set behind `GitBackend`; the edge still
round-robins requests and does not require sticky routing. The Postgres write
lease serialises concurrent writers for one repository, while
`RepositoryStorage` quorum confirms that the resulting objects and refs are
durable on more than one independent in-region copy. These are separate
invariants: a lease prevents conflicting writers, and quorum prevents a
confirmed write from depending on one storage failure domain. The shared-FS
profile keeps the same API and lease semantics for small deployments, but does
not claim the target in-region failure guarantee on its own.

- **Auth needs no session lookup, so there's nothing to pin a client to a node for.** JWT verification (§3.3, Identity & Authorization) is self-contained — the signature and claims carry everything needed, on every request, on any node.
- **Ref updates are correct regardless of which node handles them, because writers to a given repository are serialised through a Postgres lease on `repo_id` (§3.3) — not because two writers race safely.** The node accepting a push claims the lease before touching the repository; a second node pushing to the same repository waits or is told to retry. Git's on-disk ref locking still runs, but only ever single-writer, so we never depend on `O_CREAT|O_EXCL` being atomic across nodes — the assumption that is unreliable on NFS and absent entirely on S3-as-filesystem mounts.
- **This is a deliberate, narrow retreat from "no coordination at all", and it is worth naming precisely.** Writes to *one* repository serialise; **writes to different repositories stay fully parallel**, and **reads — clone, fetch, every API call — take no lease and remain completely stateless on any node.** Since reads dominate git traffic by orders of magnitude, this preserves the property that actually matters at cluster scale while removing the fragile one. The cost accepted in exchange: Postgres is now on the write path, so if it is unavailable pushes are rejected while reads keep serving.
- **The filesystem requirement is correspondingly modest** — close-to-open consistency when repository ownership moves between nodes, which NFS provides reliably — rather than atomic cross-node `O_EXCL`. **P1-10 is still a gate on clustering**, but what it must prove has changed: that the lease genuinely serialises concurrent multi-node pushes and that a lease-holder's writes are visible to the next holder, not that git's file locking survives a race we no longer allow to happen.
- **Retried pushes are idempotent**, which closes the one case sticky routing used to paper over: if a client's push is retried (a network blip) and lands on a second node after the first already applied it, the second push is a no-op fast-forward to the value already present — git reports `Everything up-to-date` rather than a conflict. The accepted cost is duplicate unpacking work in that rare double-delivery case — wasted CPU, never a correctness risk. (`GitBackend::update_ref` (§3.4) keeps the same idempotency contract for the in-process path, which is what Phase 3+ uses once transport moves in-process.)
- **Object writes need no coordination at all.** Packfiles and loose objects are content-addressed; two nodes writing the same object twice is a harmless duplicate write, not a conflict.
- **The `REF` read-model never participates in this.** It is mirrored after the fact by a `reference-transaction` hook (§3.3) and is not consulted to decide whether a push may proceed — so Postgres latency or unavailability cannot reject a push, and a stale mirror is a reconciliation problem, not a correctness one.

This still removes **sticky routing at the edge** — any node can accept any push, because whichever one accepts it claims the lease — and still removes the **Redis Redlock**, since Postgres already arbitrates and a second distributed-lock subsystem would be redundant. What it does *not* remove, contrary to this section's earlier draft, is per-repository mutual exclusion on the push path itself: that exists, it is the write lease (§3.3), and it is the price of not trusting a shared filesystem to arbitrate races.

```mermaid
flowchart TB
  subgraph Edge["Edge (Kubernetes Ingress)"]
    LB["Enterprise Auth Gateway<br/>nginx + OpenResty + Keycloak<br/>plain round-robin / least-connections — no session affinity"]
  end
  subgraph "Platform Pods (N identical replicas, Deployment)"
    N1["Pod 1: gateway + git-service + review-service"]
    N2["Pod 2"]
    N3["Pod 3"]
  end
  subgraph "Stateful Backing Services"
    PG[("PostgreSQL HA<br/>Patroni + PgBouncer — REF read-model, advisory-lock leases")]
    REDIS[("Redis Cluster<br/>rate limits, JWT revocation cache only")]
    KAFKA[("Kafka-protocol Cluster<br/>Redpanda by default")]
    OBJ[("Object Storage<br/>S3 / MinIO / Ceph / NFS")]
  end
  LB --> N1
  LB --> N2
  LB --> N3
  N1 --> PG
  N2 --> PG
  N3 --> PG
  N1 --> REDIS
  N2 --> REDIS
  N3 --> REDIS
  N1 --> KAFKA
  N2 --> KAFKA
  N3 --> KAFKA
  N1 --> OBJ
  N2 --> OBJ
  N3 --> OBJ
```

*(If Phase 6's optional CI Controller is ever built, it deploys the same way — stateless replicas claiming work from a Postgres table, per §3.3 — with no change to this picture.)*

One narrower case still needs mutual exclusion: **repository maintenance** (`gc`/repack) must not run concurrently with an active push to the same repo, or a prune could remove an object mid-write. The pattern: a short Postgres transaction attempts `pg_try_advisory_xact_lock(hash(repo_id))` — safe under PgBouncer's transaction-mode pooling, since the lock's scope is exactly that one transaction, unlike a session-scoped `pg_advisory_lock` — and, if acquired, writes a `JOB_LEASE(job_key, holder_node, expires_at)` row. The **lease**, not a held lock, spans the job's actual multi-minute duration; any node whose own attempt finds a live, unexpired lease simply skips. Any node can attempt this — Postgres arbitrates, no affinity needed, and it's a rare background operation, not a hot-path concern.

The same claim-and-lease pattern is reused for the Mirror Service's cron-style scheduling (§4.7): if all N replicas run `tokio-cron-scheduler` independently, each would fire the same scheduled job simultaneously with no coordination. Rather than electing a leader, whichever replica's timer fires first claims the `JOB_LEASE` row for that `mirror_config_id`; every other replica's timer sees a live lease and skips that tick. No persistent leader, no membership protocol — the same claim-and-lease primitive as the push write-lease (§3.3), repository maintenance, and the optional CI job-claim table (§3.3, Phase 6), reused instead of introducing a new coordination subsystem. **That this one primitive covers write serialisation, maintenance exclusion, and job scheduling alike is the main argument for choosing it** over a per-ref CAS or a separate consensus layer.

### 4.4 Metadata Schema (overview)

```mermaid
erDiagram
  ORGANIZATION ||--o{ ORGANIZATION : "has subgroup"
  ORGANIZATION ||--o{ REPOSITORY : owns
  ORGANIZATION ||--o{ USER : has_member
  ORGANIZATION ||--o{ ORG_ROLE_BINDING : "grants role at this node"
  USER ||--o{ ORG_ROLE_BINDING : holds
  USER ||--o{ REPOSITORY_PERMISSION : granted
  REPOSITORY ||--o{ REPOSITORY_PERMISSION : has
  REPOSITORY ||--o{ REF : tracks
  REF ||--o| BRANCH_METADATA : "describes (when a branch ref)"
  REPOSITORY ||--o{ COMMIT : contains
  COMMIT ||--o{ COMMIT_COMMENT : has
  COMMIT ||--o{ TASK_REFERENCE : mentions
  COMMIT ||--o| MERGE_EVENT : "is the merge commit for"
  REPOSITORY ||--o{ BRANCH_PROTECTION : has
  REPOSITORY ||--o{ WEBHOOK : has
  REPOSITORY ||--o{ PIPELINE_DEFINITION : "has (optional, Phase 6 only)"
  PIPELINE_DEFINITION ||--o{ PIPELINE_RUN : triggers
  PIPELINE_RUN ||--o{ JOB : contains
  JOB ||--o{ JOB_LOG : produces
  JOB }o--|| RUNNER : executed_by
  REPOSITORY ||--o{ LFS_OBJECT_META : tracks
  REPOSITORY ||--o{ AUDIT_EVENT : generates
  USER ||--o{ AUDIT_EVENT : performs
  ORGANIZATION ||--o{ SECRET : stores
  REPOSITORY ||--o{ SECRET : scoped_to
  REPOSITORY ||--o{ REPOSITORY : "forked as"
  REPOSITORY ||--o{ MERGE_REQUEST : "opened against (target)"
  MERGE_REQUEST }o--|| REPOSITORY : "sourced from"
  MERGE_REQUEST ||--o{ MR_REVIEW : has
  MERGE_REQUEST ||--o{ MR_COMMENT : has
  MERGE_REQUEST ||--o| MERGE_EVENT : "produces on merge"
  MERGE_REQUEST ||--o{ TASK_REFERENCE : mentions
  COMMIT ||--o{ MR_STATUS_CHECK : "has (keyed by SHA, not by MR)"
  MR_STATUS_CHECK ||--o{ CHECK_ANNOTATION : has
  MR_STATUS_CHECK }o..o| PIPELINE_RUN : "optionally reports (Phase 6 only — any external system can populate this table)"
  USER ||--o{ MR_REVIEW : submits
  REPOSITORY ||--o{ MIRROR_CONFIG : has
```

`REF` is deliberately a first-class table (see §3.3 callout), not an artifact of the storage layer. `PIPELINE_DEFINITION`/`PIPELINE_RUN`/`JOB`/`JOB_LOG`/`RUNNER` are the optional in-house Pipeline Engine's tables (§3.3, Phase 6) — they exist in the schema as a ready design, but nothing populates them by default; `MR_STATUS_CHECK` is populated by the generic Check Run API (§3.3, §4.2a) regardless of whether Phase 6 is ever built, and is keyed by **commit SHA** — a Merge Request just resolves the checks for its current head commit, since the same SHA can be the head of several MRs or none. `MR_STATUS_CHECK` carries `conclusion` and a `details_json` blob (structured build/deploy metadata — not just pass/fail); `CHECK_ANNOTATION` holds optional file/line-level annotations (GitHub-Checks-style). `COMMIT`, `BRANCH_METADATA`, `COMMIT_COMMENT`, `TASK_REFERENCE`, and `MERGE_EVENT` are covered in §4.8.

**`MERGE_REQUEST` implemented 2026-08-12 (P2-4)** — `crates/metadata::merge_request` (rows + the CAS-guarded state-machine transitions: `open` → exactly one of `{merged, closed}`, both terminal, no reopen; `is_draft` an independent flag meaningful only while `open`) and `apps/server::merge_requests` (authorization + the real merge itself: `import_ref` (when the source is a different repo — the cross-fork case this section already names), `merge_base`, `merge_trees`, `create_commit`, `update_ref`, fed through `outbox::record_push` + `refs::mirror_transaction` directly so a merge made through this API is indistinguishable, downstream, from one made by `git push`). Merging here is authorized at `write` on the target repository, deliberately **not** gated by `branch_protection` or any approval/check requirement yet — P2-9's Merge Gate is where that's meant to land. **Not yet built:** `MR_COMMENT`, and `MERGE_EVENT` as a dedicated provenance table — `merge_request.merge_commit_oid` is P2-4's own narrower record of a merge's outcome for MRs merged through this exact path; detecting a raw-pushed merge commit (no MR involved) and recording it in a real `MERGE_EVENT` table is a separate, not-yet-scoped feature.

**`MR_REVIEW` + CODEOWNERS routing implemented 2026-08-12 (P2-5).** `crates/metadata::mr_review` owns the rows — one per `(mr, reviewer)`, upserted (a reviewer's later review supersedes their own earlier one) — plus a pure `required_approvals_satisfied` counting function. `branch_protection` gained a `required_approvals` column (the "configured minimum"). `apps/server::codeowners` is a real `CODEOWNERS` parser/matcher built on `gix_glob::Pattern` (the same gitignore-pattern engine `gix`'s own `.gitignore` handling uses — CODEOWNERS' real syntax *is* gitignore syntax), with a `GET .../merge-requests/{id}/codeowners` route that computes required reviewers live: reads `CODEOWNERS` off the target branch's tip via the new `GitBackend::read_blob_at_path`, diffs the two branch tips via P2-3's `diff_tree` (its first real caller; switched to `diff_tree_paths` by `bounded-diff-budget` task 2.2/2.4 -- routing only ever needed paths and kinds, never line hunks, and a real MR proof confirms the switch changed nothing about which reviewers get routed), and routes the changed paths through the parsed rules. **Counting is real; enforcement is not** — nothing here, and nothing in P2-4's merge handler, refuses a merge for having too few approvals or unrouted CODEOWNERS reviewers. That comparison is P2-9's Merge Gate's job, which reads `required_approvals` and `mr_review` together with Check Run state. **Not built:** team-name resolution (`@org/team` → member list — this platform's role-binding model has no team concept to resolve into yet, §4.4a's grants are to individual subjects).

#### 4.4a Hierarchical Organizations

`ORGANIZATION` is a tree, not a flat table — organizations contain subgroups, subgroups contain further subgroups and repositories, matching how enterprises actually model divisions/teams (GitLab's group/subgroup model is the closest reference point). Concretely:

- **Storage:** `organization(id, parent_id, name, ...)` plus a Postgres **`ltree`** column (`path`, e.g. `acme.platform.backend`) maintained on insert/move. `ltree` gives indexed ancestor/descendant queries (`path <@ 'acme.platform'`) directly in SQL — no recursive CTEs, no separate closure table to keep in sync. A trigger keeps `path` consistent with `parent_id` on move/rename.
- **Permission inheritance:** `ORG_ROLE_BINDING` grants a role (`Owner`, `Maintainer`, `Developer`, ...) *at a node* in the tree. The Authorization Engine (`casbin-rs`) resolves effective permissions for a repository by walking from the repository's owning org up to the root via `ltree`, applying the **most specific binding wins** rule — a binding at a subgroup overrides one inherited from a parent group, matching the override semantics enterprises expect (e.g., a contractor's team gets read-only at the division level, but write access explicitly granted on one subgroup).
- **Repository-level ACLs, branch protection, and merge policies** (already in the schema) layer on top of this as the most specific level of all — org hierarchy answers "what can this user do in this org," repository/branch policy answers "what can they do to this ref."

This keeps `MetadataRepository` (§3.4) unchanged — `get_repository` and `list_permissions` simply resolve through the hierarchy internally; callers don't need to know it's a tree.

**Implemented 2026-07-28 (P1-5) — how the above became code, and the three places implementation sharpened the design.** (`crates/auth/src/authz.rs`, `crates/metadata/src/role_binding.rs`, `db/changelogs/0008-org-role-binding.sql`.)

- **Most-specific-wins is casbin's own priority effector, not a hand-written walk.** `e = priority(p_eft) || deny` stops at the first policy line that matches and takes its effect verbatim, so the resolution rule reduces entirely to *load order* — and the load order is one SQL `ORDER BY nlevel(organization.path) DESC`. Ancestry inside the matcher is a label-boundary prefix test on the materialized `ltree` path (`orgScopeMatch`), so the walk this section describes happens as a string comparison against an already-materialized chain rather than as N queries up the tree. Consequence worth knowing: `list_ancestors` is **not** on the authorization path.
- **A binding carries an effect.** `ORG_ROLE_BINDING(org_id, subject, role, effect)` where `effect ∈ {allow, deny}` — "most specific binding wins" needs a way for a subgroup to *refuse* what a parent granted, which a grant-only table cannot express. Two rules follow, and both are counterintuitive enough to state here: authorization is **closed by default** (so nothing needs an explicit `deny` merely to be withheld — `deny` exists only to override an inherited allow), and at **equal** specificity `deny` wins (deterministic, since it is part of the same `ORDER BY`, and fail-safe).
- **The role ladder is `Reader ⊂ Developer ⊂ Maintainer ⊂ Owner`**, over four actions: `read` (clone/fetch, org reads), `write` (push), `admin` (create repos/sub-orgs, move, rename), `grant` (change bindings). `grant` is `Owner`-only — the power to grant power is what lets a principal escape its own role.
- **Bootstrap:** creating a **root** org requires authentication only, and auto-grants its creator `Owner` (GitLab's model). A root org has no ancestor to hold a grant, so any stricter rule makes the system unbootstrappable; the alternative — a platform-superuser authority parallel to the org tree — is a larger decision, deliberately not taken here.
- **Addressing:** an org-owned repository is reached over git and REST at `<org ltree path, dots→slashes>/<repo path>` (`acme/platform/backend`), resolved longest-org-path-first, with the pre-P1-4 org-less global path space as the fallback. A repository has to be addressable before authorizing it means anything.
- **Repositories with `org_id IS NULL` are outside the policy universe**: no tree above them can carry a binding, so any authenticated identity may act on them, exactly as before P1-5. This is a deliberate, tested default (`Decision::AllowedUnscoped`), not an oversight — it means org-less repositories stay as open as they are today until they are given an org. Closing it is a follow-up with its own migration story, not a side effect.

**Caching, so walking the org tree isn't a Postgres round-trip per request.** Authorization is on the hot path of every git operation and API call, so re-walking the org tree from the Postgres-backed casbin adapter on every check — the expensive part — would make Postgres the latency bottleneck. Two cache layers: (1) the **compiled policy model** is held in memory per node and reloaded only on a `PolicyChanged` event (published when any `ORG_ROLE_BINDING`, ACL, or branch-protection rule changes) — casbin's own in-memory enforcer, kept warm, so the tree walk itself is a string comparison against an already-materialized `ltree` path, not N queries up the tree; (2) **per-(subject, org_path, action) decisions** are memoized with a short TTL, invalidated by the same `PolicyChanged` event scoped to the affected org subtree. A role change thus propagates to every node within one event-bus hop.

**Correction, 2026-07-29 (cross-architecture review Finding 2).** The paragraph above used to end "steady-state permission checks are in-memory, not SQL." That overstated it: resolving *which* org path a `Resource` belongs to (`org_path_of` — `get_repository` and/or `get_organization`) still runs before the memo is even consulted, so every check pays one or two indexed Postgres primary-key lookups regardless of cache hit — confirmed by enabling `log_statement='all'` and counting: three identical requests produced six `SELECT`s, not the one-per-miss the old claim implied. What P1-6 actually removed is the per-decision `load_policy` (the genuinely expensive part, and the measured ~11x speedup is real); it did not remove Postgres from the check entirely. `resolve_repository`/`org_path_of` are now themselves cached (`common::StaleWhileErrorCache`, added for Finding 3, resolved 2026-07-29) — which shrinks this to "indexed lookups on a cache miss, no Postgres round-trip on a hit" — but the accurate framing is one more cache layer on the resolution step, not "no SQL." The decision-cache hit rate and the permission-check latency SLO (P1-T3) are the metrics that confirm this is working.

**Implemented 2026-07-28 (P1-6) — both cache layers are real, one gap worth naming.** (`crates/auth/src/authz.rs`, `apps/server/src/{events,policy_relay,role_bindings,orgs}.rs`.)

- **The compiled model** moved from `tokio::sync::Mutex<Enforcer>` (P1-5's every-decision `load_policy`) to `tokio::sync::RwLock<Enforcer>`, reloaded only by `Authorizer::invalidate`. **The per-decision memo is keyed on `(subject, org_path, action)`**, not the resource id — two different repositories in the same org resolve identically, so keying on the resource would only fragment the cache for no benefit, and it's exactly the granularity `invalidate`'s `ltree`-prefix purge needs.
- **`PolicyChanged` is *not* outbox-backed**, unlike `RepositoryUpdated` (PFIX-4) — a deliberate asymmetry, not an oversight. A lost `RepositoryUpdated` is permanently missed; a lost `PolicyChanged` only means a node's cache stays stale until its own TTL memo entries expire (Postgres remains the source of truth throughout), which is exactly the self-healing property the TTL exists to provide. Building outbox-grade reliability on top of an already-self-healing mechanism would be solving a problem that doesn't exist.
- **A real correctness gap found and fixed while building this, not found by review:** moving or renaming an org node changes `organization.path` — the exact string every binding attached to that node (not an ancestor's binding, its *own*) gets baked into as `policy_org` when the compiled model is loaded. Without invalidating both the old and new address after a move/rename, a binding directly on the moved node goes dark until the next reload — confirmed with a throwaway probe before trusting the fix (`crates/auth/tests/authz_matrix.rs`'s `moving_a_node_keeps_a_binding_attached_directly_to_it_working`). `orgs.rs`'s `move_org`/`rename_org` invalidate for this reason, not just `role_bindings.rs`'s binding create/delete.
- **Cross-node propagation is proven with two independent `CasbinAuthorizer` instances over one real Postgres database and one real Redpanda broker** (`apps/server/src/main.rs`'s `a_role_change_propagates_to_another_node_via_policy_changed_within_one_bus_hop`) — node B is never invalidated directly, only through its own `policy_relay::spawn_consumer` reacting to Kafka, so the test can only pass if the bus hop is real.
- **Baseline (`crates/auth/tests/authz_matrix.rs::cache_hit_and_miss_latency_baseline`, this dev box, N=200):** a cache miss (fresh org, real Postgres lookup + casbin `enforce`) averaged **~1.35ms**; a cache hit averaged **~124µs** — roughly an 11× speedup. Not a production SLO (single dev-box run, not a controlled bench harness), but the direction and rough magnitude the design predicts, recorded here rather than only asserted in code.

**`BRANCH_PROTECTION` (P1-7) — the repository/branch-level policy this section's opening paragraph names but the ER diagram left as a bare table name.** Org-role-binding answers "what can this subject do in this org"; a repository's `branch_protection` rows answer the narrower question this section always said existed one level down: "what can they do to *this ref*," independent of whether they hold `write` on the repository at all.

- **Shape:** `branch_protection(id, repo_id, pattern, block_direct_push, block_force_push, created_at)`, `PRIMARY KEY (repo_id, id)` — `repo_id` leading per §4.12's shard-key rule, `id` a surrogate kept only because `pattern` (which can contain `/` and `*`) is an awkward REST path segment to delete by; `UNIQUE(repo_id, pattern)` is the real business key. `pattern` matching is intentionally not a full glob: exact match, or a single trailing `*` as a prefix match (`release/*`) — the two shapes every branch-protection UI anyone has shipped actually offers.
- **The rejection matrix, precisely, evaluated once per updated ref in the `pre-receive` hook (the only hook that can veto a push — see §3.3's callout and Finding 4 above):** branch **creation** (old value all-zero) is governed by `block_direct_push` alone, since there is nothing to force over; any other update is fast-forward iff `merge_base(old, new) == old` (`GitBackend::merge_base`, real `gix` ancestry — implemented for this, ahead of its originally-guessed Phase 2 owner), and is governed by `block_direct_push` alone if fast-forward, or by `block_direct_push` **or** `block_force_push` otherwise (force-push, deletion, or two histories with no common ancestor at all — "cannot prove fast-forward" is deliberately not distinguished from "definitely not fast-forward"). If the governing flag(s) require it and the pusher does not hold `admin` on the repository, the whole push is rejected — one bad ref update vetoes the entire batch, since `pre-receive` runs once per push, not once per ref.
- **Correction, 2026-07-30 (Finding 1, cross-architecture review).** The `merge_base` call above runs in the long-running **server** process, which opens the repository by path — but `git receive-pack` quarantines a push's incoming objects into `objects/tmp_objdir-incoming-*` until `pre-receive` returns, invisible to any *other* process opening the repo normally. Verified by running a real push through a real `pre-receive` hook: the server-side `merge_base` failed to resolve the new object on every non-creation update, so `is_fast_forward` was `false` unconditionally in real traffic — with `block_force_push` defaulting to `true`, a default-configured rule silently locked out every non-admin push, fast-forward included, not just force-pushes. P1-7's own end-to-end test never exercised the one matrix cell that would have caught this (an ordinary fast-forward push to a force-push-only-protected branch). Fixed by forwarding `pre-receive`'s own `GIT_OBJECT_DIRECTORY`/`GIT_ALTERNATE_OBJECT_DIRECTORIES` (the quarantine directory, whose own `alternates` already points back at the real store) as headers to the branch-protection-check endpoint; `merge_base` shells out to the real `git` binary with those env vars applied when given a quarantine override, since `gix::open`'s objects directory has no override hook. The missing matrix cell is now a test.
- **The `admin`-holder override is the documented escape hatch, not a bypass someone has to discover.** The identity that already authenticated and was authorized `write` for the push (`git_http::handler`) is threaded through as `X-Pusher-Subject`, reconstructed as a minimal `Claims`, and asked one more question of the same authorizer: does it *additionally* hold `admin`. No new authority is invented — this is the same role ladder §4.4a already defines, asked about a second, narrower action.
- **Org-less repositories cannot configure branch protection at all (Finding 4, 2026-07-30 review; correction to the paragraph below).** `CasbinAuthorizer::enforce` returns `Ok(Decision::AllowedUnscoped)` — not an error — for any repository with `org_id IS NULL` (§4.4a's `AllowedUnscoped` note below), so an unconditional `.is_ok()` admin check is true for *every* authenticated caller there, both for the `pre-receive` override and for the admin CRUD API itself: a rule created on an org-less repo would bind nobody. Rather than evaluate rules against an "admin" nobody holds, `POST /repos/{id}/branch-protection` now refuses to create a rule at all when the target repository has no `org_id` — the same "forbid rather than invent a governance rule" call the previous review's Finding 8 made for a structurally identical edge case.
- **Enforced over the same internal mTLS listener as the write-lease fence check (Finding 1/4), called from `pre-receive` right after fencing passes — but *not* with fencing's fail-open posture (correction, 2026-07-30, Finding 10).** Fencing's fail-open-on-unreachable is safe because the lease renewal heartbeat (§4.9/Finding 4) is a second, independent mechanism covering the same property for every push everywhere; branch protection has no second mechanism, and it only ever applies to refs an owner explicitly opted in, so "don't lock every push out" is the wrong default for a *protected* repo specifically. It would, however, be exactly the wrong fix to fail closed unconditionally: the hook script has no way to ask "does this repo have rules?" once the one endpoint that would answer that is the very thing that's unreachable. `storage::BRANCH_PROTECTION_MARKER_FILE` (kept in sync by the admin API's create/delete handlers, same filesystem-local-fact pattern as `FORK_NETWORK_MARKER_FILE` below) breaks that circularity: `pre-receive` fails closed on an unreachable check only for a repo whose own directory carries the marker, i.e. only for repos that actually have rules. Every other repo keeps the old fail-open behavior unchanged.
- **Verified end-to-end against a real repo, real PATs, and real `git push` invocations** (`apps/server/src/main.rs`'s `branch_protection_rejects_direct_and_force_pushes_unless_the_pusher_is_admin`) — a `Developer` (write, no admin) is rejected on a fully-locked branch and on a force-push to a partially-locked one, an ordinary fast-forward push to the force-push-only branch succeeds for the same non-admin `Developer` (the Finding 1 matrix cell), a `Maintainer` (admin) succeeds at both blocked cases, and an unprotected branch is unaffected either way. Verified by breaking four separate mechanisms in turn (the admin gate, the override itself, fast-forward detection, and the quarantine-forwarding fix itself) and confirming the right assertion fails each time.

### 4.5 Plugin System

Two tiers, not one:

- **In-process trait plugins** for first-party, trusted extensions the core team ships (e.g., an alternate pipeline DSL adapter). Compiled in, implements `Plugin` directly.
- **WASM plugins** (via `wasmtime`) for third-party or untrusted extensions — a custom webhook transformer, a repo-naming policy. Sandboxed, resource-limited, safe to load from an untrusted marketplace without risking the host process. This is the enterprise-safe answer to "everything optional is a plugin" — `dlopen`-style native plugins are a supply-chain and stability risk that most enterprises will reject outright.

### 4.6 Forks & Repository Networks

A fork is a repository that shares an object-storage lineage with its parent, not a full byte-for-byte copy repeated on every fork — otherwise forking a large monorepo a hundred times means a hundred full copies of history. The trait boundary already solves the hard part:

```mermaid
flowchart LR
  subgraph Network["Fork Network — network_id = root repository id"]
    U[("Upstream Repository<br/>RepositoryStorage: full pack/loose store")]
    FA[("Fork: alice/repo<br/>RepositoryStorage: only objects unique to the fork")]
    FB[("Fork: bob/repo<br/>RepositoryStorage: only objects unique to the fork")]
  end
  FA -.->|"read miss falls back to (ForkAwareRepositoryStorage)"| U
  FB -.->|"read miss falls back to (ForkAwareRepositoryStorage)"| U
  FA -->|"sync: internal fetch via GitBackend"| U
  FB -->|"cross-fork MR: bob/repo:feature to upstream:main"| U
```

- **Metadata:** `REPOSITORY.fork_parent_id` (immediate parent) and `REPOSITORY.fork_network_id` (the root of the tree) — the latter so "all forks in this network" is one indexed query instead of a recursive walk.
- **Storage:** `ForkAwareRepositoryStorage` (§3.4) wraps the fork's own `RepositoryStorage` plus the network root's, checking local first and falling back on a miss. A push to the fork only ever writes new objects into the fork's own store — this is literally git's `objects/info/alternates` idea, and because `RepositoryStorage` is filesystem-backed (§4.9), it can be exactly that in the common case (an `alternates` file) or a decorator over a shared CephFS/NFS mount. No component outside `storage` needs to know forks exist.
- **Syncing a fork from upstream:** the same `GitBackend::fetch_from_remote` used for mirroring (§4.7), just pointed at the network root instead of an external URL.
- **Cross-fork merge requests:** `MERGE_REQUEST` already carries independent `source_repo_id`/`source_ref` and `target_repo_id`/`target_ref` — a PR from a fork into its upstream isn't a special case in `review-service`, it's the general case with `source_repo_id != target_repo_id`.
- **Permissions:** forking is a grant evaluated on the network root ("can fork this repository"); merging into upstream is evaluated separately on the target repo/branch. Creating a fork never implicitly grants write access back to upstream.

**Implemented 2026-07-29 (P1-8) — the "not a full copy" property is real, verified by measuring it, not by assuming the implementation is correct.**

- **`GitBackend::create_repo_as_fork`** creates the fork's bare repo (same `git init --bare` + hooks as any repository) and writes `objects/info/alternates` naming the network root's `objects/` directory — git's own object-sharing mechanism, honored natively by both the `git` binary and `gitoxide`. **No object is ever copied at fork-creation time.** This is what makes real `git`/`gitoxide` reads on the git-protocol hot path (clone, fetch, upload-pack) transparently fork-aware with zero changes to `smart_http`/`git_http.rs` — the CGI bridge never needed to learn forks exist.
- **A fork's `refs/` namespace is not shared by alternates** (refs are per-repository, not part of the object store) — a fresh fork would otherwise have zero branches despite every object being resolvable. `create_repo_as_fork` also seeds the fork's refs from the network root's `git for-each-ref` output at creation time: cheap (refs are 40-byte pointers, not objects), and it's what makes a fresh fork actually look like its parent, the way every real "fork" button behaves.
- **Correction, 2026-07-30 (Finding 7, cross-architecture review).** Ref seeding shells `git update-ref` out from the server process itself, not from the CGI subprocess `serve_smart_http` sets `APP_INTERNAL_REF_CALLBACK_URL` on — so the `reference-transaction` hook the fork just had installed exits 0 and mirrors nothing, leaving a fresh fork with a full ref set on disk and zero rows in `REF` (§3.3) until the first real push. Fixed by having `repos::fork_repo` call `refs::reconcile` directly against `GitBackend::list_refs`'s output right after `create_repo_as_fork` succeeds — keeps `crates/git` unaware of the read-model, matching every other boundary in this section, rather than threading the callback env vars through a non-CGI subprocess.
- **`storage::ForkAwareRepositoryStorage`** gives `RepositoryStorage`'s own granular methods (`open_pack`, `read_object_range`, `list_objects`) the identical local-first-fallback-on-miss property, for whatever future gitoxide plumbing bypasses `gix::open`'s automatic `alternates` resolution — reading a small `storage::FORK_NETWORK_MARKER_FILE` the fork's own directory carries, entirely within `storage`'s own filesystem conventions (never queries `metadata`/Postgres, honoring §4.1's forbidden edge). Safe to wrap **every** repository unconditionally — a non-fork repo has no marker file, so the decorator no-ops — which is what lets `apps/server`'s composition root wrap `AppState.storage` once, for good, without ever asking "is this repo a fork" itself.
- **Verified by measuring, not asserting:** forking two parent repos differing by more than 5× in real on-disk size produces two forks whose own on-disk size is near-identical and small (within ~4KB of each other) — the actual DoD property, proven directly rather than inferred from the implementation being "supposed to" avoid copying. Also verified: a real clone of a fresh fork (before any push to it) resolves the network root's full history over real Smart HTTP, the specific commit object is genuinely absent from the fork's own loose-object store, a push to the fork adds exactly the objects that push introduced and nothing more, and the source repository is completely unaffected by a push to its fork.
- **`MetadataRepository::create_fork_repository`/`list_fork_network`** are new, separate methods rather than parameters added to `create_repository` — every existing non-fork call site would otherwise need touching for a feature that's optional per repository. `list_fork_network` matches on `id = network_id OR fork_network_id = network_id` rather than requiring a root to carry a self-referential `fork_network_id` — a root's own column is `NULL` (it isn't a fork of anything).
- **`POST /repos/{id}/fork`** requires `read` on the source (anyone who can clone a repo may fork it) and, independently, the same `admin`-on-target-org check `POST /repos` already makes if `org_id` is given — forking never implicitly grants anything back on the source. Forking an already-forked repository points the new fork's alternates and marker directly at the *original* network root (via the source's own `fork_network_id`, falling back to the source's own id if the source isn't itself a fork), not at the intermediate fork — so a chain of forks never grows a chain of alternates.
- **Correction, 2026-07-30 (Finding 5, cross-architecture review), user's call.** `org_id` on the fork request was optional with no relationship enforced to the source's own scope — an org-scoped source forked with no destination `org_id` landed in the org-less space, which (§4.4a's `AllowedUnscoped` note) is `read` *and* `write` for any authenticated identity. Since fork seeding is a real ref/object share (this section, above), not an empty shell, one authenticated `POST` and no other privilege could republish an org-scoped repository's complete history to a strictly wider audience than it ever had — the same shape as the previous review's Finding 8, one level down. Fixed by refusing the fork outright (400) when the source has an `org_id` and the request doesn't name one — the same "forbid at the edge" call as Finding 4's branch-protection fix, made together since they are the same question ("what happens at the edge of the org tree") asked twice.

### 4.7 Mirroring & Replication

"Replication" covers three genuinely different problems — worth separating so each gets the right owner:

1. **Intra-region repository durability** and **cross-region replication** are separate contracts. For the target-availability profile, the platform owns the observable invariant for **`RepositoryStorage`**: more than one independent in-region copy, quorum confirmation before acknowledging a push, healthy-copy selection for reads, and repair of lagging copies. The implementation may use a local-disk replica coordinator, a storage cluster, or another backend; choosing CephFS, NFS, or a specific vendor is not the contract. A shared filesystem remains valid for small deployments, but a single shared failure domain does not satisfy this target by itself. For **`BlobStore`** (LFS/artifacts), durability remains a property of the configured object-storage backend, such as S3 cross-region replication or Ceph RGW pool replication. The one thing the platform *does* own in all profiles is keeping these stores — plus the Postgres ref DB — mutually consistent across a restore; that's §4.11.
2. **Repository mirroring** (keeping a repo in sync with an *external* remote — GitHub, GitLab, another instance of this platform) **is** an application feature, owned by the new `mirror-service`:

```mermaid
sequenceDiagram
  participant Sched as Mirror Scheduler (tokio-cron-scheduler)
  participant Mirror as Mirror Service
  participant Git as Git Service (GitBackend, client-side)
  participant Ext as External Remote
  participant Bus as Event Bus

  Sched->>Mirror: due: pull-mirror repo X
  Mirror->>Git: fetch_from_remote(repo X, remote_url, creds)
  Git->>Ext: git fetch
  Ext-->>Git: pack data
  Git->>Git: update refs (CAS)
  Git-->>Bus: publish RepositoryUpdated
  Note over Mirror,Bus: push-mirrors instead react to RepositoryUpdated directly<br/>and call push_to_remote near-real-time, no polling needed
```

   `MIRROR_CONFIG(repo_id, direction[push|pull], remote_url, credentials_secret_id, schedule, last_sync_status)` is the only new metadata this needs — the fetch/push machinery is the exact pair of `GitBackend` methods already added for fork sync. Since every Mirror Service replica runs its own `tokio-cron-scheduler` independently (no sticky routing, §4.3), each scheduled tick claims a `JOB_LEASE` row before running — the same claim-and-lease pattern used for repo maintenance — so N replicas never fire the same pull-mirror job N times.

3. **Geo-replication** (a second region serving reads with low latency, or full multi-region DR) is a materially larger effort than either of the above, and is deliberately scoped as a **forward-looking sketch, not a committed design**:

```mermaid
flowchart TB
  subgraph "Region A (primary — accepts all writes)"
    PA["Platform pods"]
    PGPRI[("Postgres primary")]
    OBJA[("Object Storage — region A")]
  end
  subgraph "Region B (regional reads)"
    PB["Platform pods — read-only git ops"]
    PGREP[("Postgres logical replica")]
    OBJB[("Object Storage — region B, replicated")]
  end
  PA --> PGPRI
  PA --> OBJA
  PGPRI -- "logical replication" --> PGREP
  OBJA -- "async replication" --> OBJB
  PB --> PGREP
  PB --> OBJB
  PB -. "writes forwarded to" .-> PA
```

   A single write-region with regional read replicas captures most of the latency win for clone/fetch-heavy traffic without taking on active-active conflict resolution. Full multi-writer geo-replication — every region accepting pushes — needs a cross-region arbiter for the write lease (§3.3), since a lease held in one region's Postgres says nothing about writers in another, and the shared filesystem the lease protects does not span regions either. That means either a consensus layer under the lease or a CRDT-style resolution policy for concurrent ref updates — and it is the same question the research track on alternative coordinators (etcd/Raft, local-disk replication) is parked against. Intentionally left for its own future design pass (see Phase 5, §8) rather than folded into §4.3's single-region cluster model.

### 4.8 Commit & Branch Metadata, Comments, and Task Linking

Git itself has no concept of "a comment on this commit" or "this commit closes ticket ACME-123" — that's presentation and integration layered on top, and it belongs in Review & Collaboration Service, not Git Service. The one new idea this needs is a **read-model index**: a Postgres shadow of commit/branch data, rebuildable by replaying `RepositoryUpdated`, so nothing outside `git` ever has to walk the object graph to answer "what commits are on this branch" or "who commented on this SHA."

```mermaid
C4Component
  title Component View — Commit/Branch Metadata, Comments & Task Linking

  Container_Boundary(idx, "Review & Collaboration Service (extended)") {
    Component(indexer, "Commit/Branch Indexer", "Rust", "Subscribes to RepositoryUpdated; walks new commits via GitBackend; writes COMMIT and BRANCH_METADATA rows")
    Component(ccomments, "Commit Comments", "Rust", "General or inline (file + line) comments anchored to a commit SHA, independent of any MR")
    Component(extractor, "Task Reference Extractor", "Rust, regex (org-configurable patterns)", "Scans commit messages and MR descriptions for external task references")
    Component(connector, "TaskTrackerConnector impls", "Rust trait + Jira/Azure Boards/ServiceNow/webhook clients", "Optionally resolves a reference's title and/or transitions its status on merge")
  }

  ContainerQueue(bus, "Event Bus", "Kafka protocol", "")
  ContainerDb(pg, "Metadata Store", "Postgres", "COMMIT, BRANCH_METADATA, COMMIT_COMMENT, TASK_REFERENCE, MERGE_EVENT")
  System_Ext(tracker, "External Task Tracker", "Jira / Azure Boards / ServiceNow / other")

  Rel(bus, indexer, "RepositoryUpdated{repo, ref, new commits}")
  Rel(indexer, pg, "writes COMMIT / BRANCH_METADATA")
  Rel(indexer, extractor, "new commit messages")
  Rel(extractor, pg, "writes TASK_REFERENCE")
  Rel(extractor, connector, "resolves / transitions, best-effort async")
  Rel(connector, tracker, "REST API")
  Rel(ccomments, pg, "writes COMMIT_COMMENT")
```

- **`COMMIT` is a read-model, not a second source of truth.** The git object database remains authoritative; `COMMIT` rows (sha, author, committer, message, parents, authored/committed timestamps) exist purely so search, comments, and task links have something to join against without opening packfiles on every request. If the index and the object store ever disagree, replaying `RepositoryUpdated` from the beginning rebuilds it — the same property `search-service` already relies on.
- **`BRANCH_METADATA`** carries the descriptive layer `REF` (§3.3) intentionally doesn't: description, default-branch flag, and (via `MERGE_EVENT`) which merge requests have landed on it. `REF` is the mirrored ref-state read-model (authority is git on disk, §3.3); `BRANCH_METADATA` is a one-to-one enrichment on top of it, not a competing model.
- **`MERGE_EVENT`** records every merge commit's provenance — source/target branch, strategy, and (if one exists) the `MERGE_REQUEST` it came from — regardless of whether the merge happened through Review Service or as a raw pushed merge commit. This is what lets an auditor answer "was this merged through review, or did someone push directly past branch protection" (§9 risk list already flags branch-protection enforcement; this is the record that makes it checkable after the fact).
- **Task linking is pattern-based and pluggable.** Each org configures the reference patterns it cares about (a Jira project-key regex, `Fixes #123` for the platform's own issues if the issue-tracker plugin from the README is enabled, etc.). `TaskTrackerConnector` is a small trait — `resolve()` to fetch a human-readable title for display, `transition()` to optionally close/move a ticket when the referencing commit lands on the default branch — with first-party implementations for common trackers and a WASM path (§4.5) for anything custom. Both calls are best-effort and async: a Jira outage delays a status transition, it never blocks a push or a merge.
- **Where this plugs into what's already designed:** the indexer is just another Kafka consumer with the same idempotency concern as everything else on the bus (§4.2) — indexing the same commit twice is a harmless upsert on `(repo_id, sha)`, so no claim table is needed here the way CI job dispatch would need one.

**Commit/Branch Indexer implemented 2026-08-12 (P2-6).** `crates/metadata::commit_index` owns `commit_index` (named for a real, mundane reason: `COMMIT` is a reserved SQL keyword) and `branch_metadata` — both idempotent upserts, `ON CONFLICT DO NOTHING` for commits (immutable once they exist; a sha *is* the content hash) and `ON CONFLICT DO UPDATE` for `is_default` (recomputed per push, not fixed at creation). `apps/server::indexer` is the fourth real `dlq::run_with_dlq` adopter (after `policy_relay`/`audit`/`webhooks`): it walks each push's new commits via the two new `GitBackend` methods this task added — `commit_log` (a real revision walk, full metadata) and `resolve_head` (the real branch HEAD names, answering `BRANCH_METADATA`'s "default-branch flag" honestly rather than leaving it `false`). A branch deletion (`RepositoryUpdated` with an all-zero `new`) deletes its `branch_metadata` row rather than walking a nonexistent oid. **No REST query API yet** — this task's own DoD is the read-model itself; a caller (search-service, comments, task-linking) gets one when it needs one, not preemptively.

**Commit Comments + Task Reference Extraction implemented 2026-08-12 (P2-7).** `crates/metadata::commit_comment` owns `commit_comment` (general or inline, distinguished by whether `file_path`/`line` are both present or both `NULL` — no separate "kind" column); `crates/metadata::task_reference` owns `task_reference_pattern` (org-configured regexes) and `task_reference` (what got matched, upserted on `(repo_id, sha, reference_text)`), plus the pure `extract_references` function the indexer calls directly (no I/O, its own fixture suite). **`TaskTrackerConnector` (`crates/metadata::task_tracker`, moved there from `apps/server::task_tracker` by UI-8d so `crates/agentgw` — a library crate that structurally cannot depend on a bin-only `apps/server` — can reach it too) targets a reference HTTP double, not a live Jira** — this sandbox has no reachable tracker instance; `scripts/task-tracker-reference-server.py` is the standalone reference implementation (mirroring P1-14's `webhook-receiver-example.py` precedent), and `HttpTaskTrackerConnector` speaks a minimal, honestly-documented shape (`GET /issue/{key}`, `POST /issue/{key}/transition`) rather than Jira's real API — see that module's own doc and `tasks/phase-2-context.md`'s P2-7 entry for the recorded decision. Extraction rides the same indexer pass P2-6 already built: once a commit's repo resolves to an org (an org-less repo has no `task_reference_pattern` to extract with, the same "policy needs an org" precedent `branch_protection` set), each new commit's message is scanned and matches are upserted, then `resolve()`'s title fetch and (only for a commit landing on the default branch) `transition()` are both best-effort — logged on failure, never a `Retry`/`Poison` outcome, matching this section's own "never blocks a push" contract. REST surface: `POST`/`GET /repos/{id}/commits/{sha}/comments`, `GET /repos/{id}/commits/{sha}/task-references`, and `GET`/`POST`/`DELETE /orgs/{id}/task-reference-patterns` (`admin` on the org, same reasoning as `branch_protection`'s routes). **`MERGE_EVENT` and first-party non-reference `TaskTrackerConnector` implementations (Jira/Azure Boards/ServiceNow) remain unimplemented** — out of this task's scope.

### 4.9 Storage Physics: Why Two Traits, Not One

This is the correction that matters most for the platform actually performing in production. The tempting design — one `ObjectStorage` trait, S3 underneath, everything uniform — is the single most common mistake git-hosting projects make, and it fails on contact with how git actually reads data.

```mermaid
flowchart LR
  subgraph Hot["Git HOT PATH — RepositoryStorage"]
    direction TB
    H1["clone / fetch → pack generation:\nthousands of small random object reads"]
    H2["merge-base / graph walk:\nchase parent pointers, object by object"]
    H3["delta resolution:\nmmap packfiles, seek within them"]
  end
  subgraph Cold["COLD / LARGE — BlobStore"]
    direction TB
    C1["LFS blob: one big file, whole"]
    C2["CI artifact / cache: write once, read rarely"]
  end
  Hot --> FS["POSIX filesystem\nlocal NVMe / CephFS / NFS\n(µs latency, mmap, seek)"]
  Cold --> OS["Object store via OpenDAL\nS3 / MinIO / Azure / GCS\n(10–50ms/object, streaming, presign)"]
```

| | Git hot path | LFS / artifacts / caches |
|---|---|---|
| Access shape | Many small random reads; mmap; seek within packs | Few large sequential objects |
| Latency tolerance | Microseconds — a clone touches thousands of objects | Tens of ms is fine — one object per operation |
| Right substrate | **POSIX filesystem** (`RepositoryStorage`) | **Object store** (`BlobStore` via OpenDAL) |
| Why | gitoxide mmaps packs and walks the graph object-by-object; S3 per-object latency × thousands = unusable | Large, write-once, latency-tolerant — exactly S3's sweet spot |
| Precedent | GitHub DGit/Spokes, GitLab Gitaly, Bitbucket — all filesystem | Every platform puts LFS/artifacts on object storage |

**Consequences already threaded through the doc:**
- `RepositoryStorage::open_pack` returns an `Mmap`, and reads are range-based — never "load the whole object into owned `Bytes`," which would blow up on multi-GB packfiles.
- **The small/shared deployment profile uses a shared *filesystem* for git** (CephFS or NFS), not shared S3 — so stateless nodes can attach the same `RepositoryStorage` mount, while `BlobStore` stays S3. Node-local NVMe is the single-node / dev case. A target-availability deployment instead needs independent in-region copies and quorum; a shared mount alone is not its durability proof.
- `BlobStore::presign_get`/`presign_put` let large LFS and artifact transfers go **client ↔ object store directly**, instead of proxying gigabytes through the platform pods.
- This is a real cost the plan must price: it makes `RepositoryStorage` + gitoxide's storage bridge a larger task than "call OpenDAL" (see re-scoped P0-T3, `DELIVERY_PLAN.md`).

**Implemented 2026-07-29 (P1-9) — `BlobStore` is real, and "backend selection is config-only" is proven by running the same contract suite against two genuinely different backends, not just asserted from the trait's shape.**

- **`crates/storage::blob`**: `BlobStore` exactly as sketched in §3.4 (`get_stream`/`put_stream`/`delete`/`stat`/`presign_get`/`presign_put`), backed by one `opendal::Operator` inside `OpenDalBlobStore`. `ByteStream` chunks are `std::io::Result<Bytes>` — matching what `opendal`'s own streaming types already produce, so `get_stream`/`put_stream` need no conversion layer at the boundary that matters most (never buffering a whole object into memory, the entire reason this trait is separate from `RepositoryStorage`).
- **`BlobStoreConfig` is the whole backend-selection surface.** `S3(S3Config)` covers both real AWS S3 and MinIO — MinIO's entire purpose is speaking the S3 API, so the two are one variant distinguished by `endpoint`, not two Rust types. A `Fs { root }` variant (`opendal`'s own local-directory service) is also enabled — not part of the target architecture's backend list, kept specifically so "backend selection is config-only" can be *exercised*: the identical contract-suite test body runs against a real MinIO container and a real local directory, with nothing but a different `BlobStoreConfig` value between them.
- **Presigning is MinIO-only in the test suite**, not because the trait is backend-specific, but because a local-filesystem backend genuinely has no URL to presign against — `opendal-service-fs` carries no `presign_read`/`presign_write` support at all, which is the honest reason, not a shortcut. Verified against real MinIO with a plain, credential-less HTTP client: a presigned `PUT` uploads without any access key, and the object is then readable both through the store's own `get_stream` and through a second, independently-presigned `GET`.
- **`region`, `access_key_id`, `secret_access_key` are unauthenticated request-shape details, not identity** — nothing here yet resolves them through `SecretStore` (P1-11, not built), so a real deployment's MinIO/S3 credentials would need that wiring before this is production-ready; P1-9's own DoD only asks for the trait and the contract suite, not credential-at-rest handling.

**Implemented/verified 2026-07-30 (P1-10) — the §9 #1 risk's other half (shared-filesystem behavior under real concurrent multi-node access; PFIX-5's own verdict measured neither half of this risk — see `tasks/phase-fix-context.md`).**

- **Real NFS/CephFS needs root this sandbox doesn't have** (`mount -t nfs` needs `CAP_SYS_ADMIN` and a loaded `nfsd`/`nfs` kernel module at the host level; confirmed by hand, not assumed — no passwordless `sudo` here). User's call, 2026-07-29: substitute `sshfs` — not NFS, and this is not claimed as a replication of NFS's exact close-to-open protocol semantics, but a genuinely real, `FUSE`-mediated, network-transported filesystem with real latency and real caching behavior, entirely unprivileged (`scripts/setup-shared-fs-mount.sh`: a per-user `sshd` on a high port + `sshfs`, idempotent).
- **`RepositoryStorage`'s contract suite passes over the real mount** (`crates/storage`'s `repository_storage_contract_suite_passes_over_a_real_shared_fs_mount`) — same assertions as every local-NVMe test, run again against the network filesystem. **Latency, measured, not guessed** (`shared_fs_write_and_read_latency_vs_local_nvme`, `--ignored`, N=100 `write_object` calls of ~4KiB each, this dev box): local NVMe **~22µs/op**, the shared `sshfs` mount **~250-270µs/op** — roughly **10-12×**, three runs consistent within that band.
- **The write lease genuinely serialises concurrent pushes from different real nodes over the real shared mount** — two fully independent `AppState`s, their own sockets, their own `node_id`s, sharing one Postgres and one physical repo directory, pushing concurrently to the same repository: neither lost, neither interleaved, the repository `fsck`-clean afterward. **Verified by breaking, and the break's own result is itself a recorded, honest data point**: with the lease bypassed, the corruption test *still passed* three times running (different branches, no git-level ref conflict, and `sshfs`'s SFTP-backed semantics evidently held up on this box) — real evidence about this specific substitute filesystem, not evidence the lease is unnecessary. The direct mechanical proof (a second real node's push genuinely *waits*, confirmed with a 3s checkpoint after finding `sshfs`'s own latency made the original 400ms local-NVMe checkpoint indistinguishable from "just slow") is what actually fails when the mechanism is disabled.
- **Different repositories from different real nodes stay parallel; reads take no lease from a real second node either** — both re-proven with two real `AppState`s rather than the single-process simulated-foreign-holder shape the pre-P1-10 tests used.
- **Close-to-open consistency holds over the real mount**: a push from node A is immediately visible — same commit, same content — to a *fresh* `git clone` from node B, no delay, no retry. This is the one property the task's own DoD singled out as a trigger to reconsider the arbitration model if it failed; it did not fail.
- **Lease renewal and fencing re-proven across two real node identities**: a real renewal from node A defeats a real takeover attempt by node B while node A is still legitimately working; when node A's renewal genuinely stops (simulated crash — TTL forced into the past, no fabricated "impostor-node" string), node B's real takeover succeeds and node A's own real fence-check (over its own real internal mTLS listener) correctly reports the loss.
- **The real, unplanned finding: "reads keep serving during a Postgres outage" was still false for every PAT-authenticated request** — see this section's own correction note above and `tasks/phase-1-context.md`'s P1-10 entry for the full fix (a stale-answer fallback for `auth::pat::verify` that falls back only on genuine unreachability, never on a real revocation). Found by this task's own real-outage, two-real-node test — not smoke-tested, exactly per the original DoD's own instruction.
- **A second, adjacent gap found and fixed the same way**: `test_support::ephemeral_db_pool()` (every test's Postgres pool) never carried Finding 3's `acquire_timeout` tightening — only `apps/server::main`'s production pool did. A real-outage test using the untightened test pool took 100+ real seconds to fail over even though the application code was already correct, because the *pool itself* was silently using sqlx's 30s default. Fixed by applying the same 5s tightening to the shared test fixture.

### 4.10 Secrets Handling

The schema models secret *metadata*; this section covers where the *values* live — because "store the byte" is a security-review blocker if left implicit. The platform holds real secrets: mirror-remote passwords, deploy keys, webhook signing keys, PAT hashes (already argon2, §3.3), and — if Phase 6 is ever built — CI variables.

```mermaid
flowchart LR
  caller["Mirror / Notification / (Phase 6) CI"] -->|"secret_id"| ss["SecretStore trait"]
  ss --> vault["Vault impl\n(dynamic + static secrets)"]
  ss --> env["KMS-envelope impl"]
  env -->|"decrypt DEK"| kms["Cloud KMS / Vault Transit\n(holds the KEK)"]
  env -->|"ciphertext + dek_id only"| pg[("Postgres SECRET table\n— never plaintext")]
```

- **`SecretStore` is a trait, two implementations.** A **Vault** impl (the enterprise default — Vault already owns rotation, dynamic secrets, and audit) and a **KMS-envelope** impl for installs without Vault: a KMS-held key-encryption-key wraps per-secret data-encryption-keys; Postgres stores only `{ciphertext, dek_id, nonce}`, never plaintext.
- **`credentials_secret_id`** (used by `MIRROR_CONFIG` §4.7, and CI configs in Phase 6) is an opaque handle resolved through `SecretStore` at use time — the resolving service holds the plaintext only in memory, for the duration of the operation.
- **Blast-radius control:** secret decryption is a distinct, audited capability (every resolve emits an `AUDIT_EVENT`); a compromised service that can *read* `SECRET` rows still only has ciphertext without the KMS/Vault grant.
- **Scope:** the `SecretStore` trait and KMS-envelope impl land in Phase 1 (needed the moment mirroring stores remote credentials, P1 webhook/mirror work); the Vault impl can follow as a drop-in.

**Implemented (P1-11), 2026-08-11.** `KmsEnvelopeSecretStore` (`crates/secrets`) is the KMS-envelope impl above, real rather than sketched:

- **Dev KMS: Vault dev-mode Transit** (`docker-compose.yml`'s `vault` service, `scripts/init-vault-transit.sh`) — chosen over a LocalStack KMS or a static dev KEK file specifically because it dual-purposes as the target for the eventual real-Vault `SecretStore` impl (this section's other diagram branch): same Transit HTTP API, just not in dev mode. `crates/secrets/src/vault.rs` is a minimal client (`encrypt`/`decrypt` against one named Transit key) — not a general Vault SDK, matching P1-9's own "minimal surface" discipline for `opendal`.
- **Envelope, literally as diagrammed:** a fresh random 256-bit DEK per secret, AES-256-GCM-encrypts the plaintext under it, then Transit's `encrypt` operation wraps the DEK under the KEK (which never leaves Vault). Postgres's `secret` table holds exactly `{ciphertext, nonce, wrapped_dek}` — `wrapped_dek` is Vault's own versioned `vault:v1:...` ciphertext, not a raw key in any form. The raw DEK is zeroized (`zeroize`) immediately after use on every path, success or failure.
- **`secrets` owns the `secret` table directly**, not through `metadata` — settles the 2026-07-29 cross-architecture review's Finding 9, deliberately left open for whoever picked up P1-11 (`tasks/phase-1-context.md`). The established convention going forward: a trait crate may own tables private to its own domain (never queried by another crate's trait); `metadata` stays the single source of truth only for entities *other* crates need to look up (repo, org, ref). `auth::pat` already did this for `personal_access_token`; this is the second data point, now written down as the rule rather than left as two independent precedents nobody named.
- **Audit crosses the crate boundary via an injected trait, not a direct dependency.** `secrets::SecretAuditSink` is called once per successful `resolve`; `apps/server`'s `secrets_audit::KafkaAuditSink` is the real implementation, publishing `SecretDecrypted` directly to Kafka (not outbox-backed, deliberately — see the event's own doc comment) — the same ship-the-event-ahead-of-its-consumer shape `PolicyChanged` used ahead of P1-12, since P1-13's audit service doesn't exist yet.
- **`AppState.secret_store` is wired but has no caller yet** — no REST route, no mirror/webhook credential path exists in this phase to call it from. Matches P1-9's own precedent for `BlobStore`: a trait crate can be real and fully tested (`crates/secrets`'s own suite, plus an `apps/server` end-to-end test proving a real `resolve()` through the real composition root publishes a real Kafka message) without every future caller existing yet.

### 4.11 Backup, Restore & Cross-Store Consistency

Refs live in Postgres; objects live in `RepositoryStorage`; LFS/artifacts in `BlobStore`. Three systems with independent backup schedules means a naive restore can land them at different points in time — and **a ref pointing at an object that wasn't in the object backup is repository corruption.** This is a real operational hazard that most "we use S3, it's durable" designs never confront.

**The ordering rule (write path makes this safe):** git objects are content-addressed and write-once — an object is durable *before* any ref is updated to point at it (a push writes objects, *then* git CAS-updates the ref on disk, §3.3/§4.2). Backups exploit that same ordering:

```mermaid
flowchart TB
  subgraph Backup["Backup order (objects lead, refs follow)"]
    B1["1. Snapshot RepositoryStorage + BlobStore\n(objects — write-once, safe to capture anytime)"]
    B2["2. THEN snapshot Postgres\n(refs point only at already-captured objects)"]
    B1 --> B2
  end
  subgraph Restore["Restore & reconcile"]
    R1["Restore objects to snapshot S_obj"]
    R2["Restore Postgres to a point ≤ S_obj"]
    R3["fsck-on-restore: quarantine any ref\nwhose target object is missing"]
    R1 --> R2 --> R3
  end
```

- **Invariant:** the Postgres restore point must be **≤** the object-store snapshot time. Refs may then be slightly *behind* the objects (a few just-pushed commits become unreferenced, and are reclaimed by the next `gc`) — harmless. The reverse (refs ahead of objects) is the corruption case, and the ordering rule forbids it.
- **`fsck`-on-restore** is a required, tested step (not prose): after any restore, every ref's target is verified to exist in `RepositoryStorage`; danglers are quarantined into a `recovered/` namespace and reported, never served as if valid.
- **This is a testable DoD**, added to the Scale-Out phase (P3): a restore-consistency chaos test that backs up under active push load, restores, and asserts zero refs pointing at missing objects.

### 4.12 Postgres as the Write Ceiling — Shardable by Construction

Postgres now carries the **push write-lease** (§3.3 — one short transaction per push, and the only piece here that can reject a user-facing operation if the database is unavailable), the `REF` read-model (mirrored on every push, off the correctness path), metadata, the casbin policy store, user/session data, advisory leases, and job claims — all on one write primary. That concentration is deliberate and operationally cheap *now*, but it's also the platform's single write-throughput ceiling, so the schema is designed so it can be sharded later **without a rewrite**, even though sharding isn't built on day one.

- **Every hot table carries `repo_id` (or its owning `org_id`) as a real, indexed column — nothing hot is keyed only by a global surrogate that would force a full-table scatter to answer a repo-scoped query.** **Correction (P3-9, 2026-08-13, real schema audit — see `tasks/phase-3-context.md`'s P3-9 entry for the full table-by-table finding):** this line originally claimed `repo_id`/`org_id` leads the *primary key* on `REF`, `COMMIT`, `MR_STATUS_CHECK`, `JOB_LEASE`, "and friends." True for `REF`, `JOB_LEASE`, `COMMIT` (`commit_index`/`branch_metadata`), `branch_protection`, and `outbox` — **false as literally written for `MR_STATUS_CHECK`** (the one this line explicitly named) and for most tables added since (`commit_comment`, `task_reference`, `merge_request`, `mr_review`, `webhook_config`/`webhook_delivery`, `check_annotation`, `org_role_binding`, `mirror_config`): each carries `repo_id`/`org_id` in a `UNIQUE` constraint or a secondary index, which keeps repo-scoped *queries* efficient today, but Postgres's own declarative-partitioning rule requires the partition column inside **every** unique constraint including the primary key — so partitioning these by `repo_id` as currently defined is blocked, not mechanical, until each gets a real migration moving `repo_id`/`org_id` into its primary key (and, for FK children like `check_annotation`/`mr_review`/`webhook_delivery`, cascading that change through their own parent references). `merge_request` is the hardest case of the set — it carries *two* repo references (`source_repo_id`, `target_repo_id`), which can already point at repos on opposite sides of a hypothetical future shard split, a real design question a PK reshuffle alone doesn't answer. Not fixed in this pass — recorded as a real, scoped-but-deferred follow-up, the same "audit found a gap, don't silently claim otherwise" discipline this project applies everywhere else.
- **No cross-repo transaction is required on the hot path** — a push touches exactly one repo's refs and objects, so a repo (or org) is a clean shard boundary. The event bus, not a distributed transaction, is what fans a change out to search/audit/etc.
- **The stated ceiling:** a single primary caps total sustained push/ref-update throughput; that number is measured in P3-T1 and turned into a regression-guarded SLO. When it's approached, the migration is "route by `repo_id` range/hash to one of N Postgres clusters" — mechanical, because the key is already there — not "retrofit a shard key into a live schema," which is the painful version this avoids.
- Read scaling is separate and easier: hot read paths (blame, history, permission checks) are cache-fronted (§4.4a) or served from the `COMMIT` read-model (§4.8), and regional read replicas are the Phase 5 story (§4.7).

### 4.13 Code Intelligence & Agent Substrate

This is the layer that makes the platform a first-class place for AI agents (and, not incidentally, humans onboarding onto a codebase) to *work*, not just a place code is stored. It is designed entirely as **event-bus-fed read-models behind the API/plugin boundary** (Principle 8) — `git-service` gains nothing and knows nothing; every capability here subscribes to the same `RepositoryUpdated` / `MergeRequestMerged` events that already drive search and the commit indexer (§4.8), and every one is rebuildable by replay.

```mermaid
flowchart TB
  bus["Event Bus (Kafka protocol)"]
  subgraph RM["Intelligence read-models (event-fed, replay-rebuildable)"]
    ci["Code Intelligence Graph\n(SCIP: defs / refs / call graph / ownership)"]
    emb["Semantic Index\n(embeddings over code, docs, MRs, ADRs)"]
    rat["Rationale Graph\n(commit → MR → review → task → ADR)"]
    prov["Provenance & Outcome Ledger\n(who/what authored; merged/reverted/incident)"]
  end
  subgraph GW["Agent Gateway"]
    mcp["MCP server\n(platform capabilities as typed tools)"]
    authzf["AuthZ filter\n(every result permission-checked, §4.4a)"]
    ws["Ephemeral Agent Workspace\n(k8s Job + Kata, reuses CI infra)"]
  end
  agent["AI Agent (scoped principal)"]
  human["Human (same APIs)"]

  bus --> ci
  bus --> emb
  bus --> rat
  bus --> prov
  ci --> authzf
  emb --> authzf
  rat --> authzf
  prov --> authzf
  authzf --> mcp
  mcp --> agent
  authzf --> human
  agent -->|"propose-not-merge, audited"| ws
  ws -->|"opens MR like any client"| bus
```

**The six capabilities, each mapped to a pain it removes and a pattern it reuses:**

1. **Agent Gateway (MCP) + Agent Identity.** The platform exposes a **Model Context Protocol** server so any agent consumes platform capabilities (repo tree, precise diff, blame, references, review state, ownership) as typed tools — no HTML scraping, no reverse-engineered REST. Agents are **first-class principals** in the existing auth model (§3.3, §4.4a): a distinct principal *kind*, with **capability-scoped, short-lived tokens** (the JWT machinery already exists), defaulting to **propose-not-merge** — an agent can open an MR, comment, and post checks, but cannot push to a protected branch or self-merge unless explicitly granted. Every agent action is audited (§4.4) and rate-limited, with an admin kill-switch. *Removes: "how do I even talk to the platform, safely."*
2. **Code Intelligence Graph (SCIP).** A precise, language-aware symbol index — definitions, references, call graph, import/dependency edges, CODEOWNERS ownership — computed per push by standard **[SCIP](https://github.com/sourcegraph/scip)/LSIF** indexers and stored as a read-model. Turns "grep and hope" into "find all references to this symbol / who calls this / who owns this path" as exact queries. *Removes: textual-search misses.*
3. **Semantic Index (embeddings).** A vector index over code, docs, commit messages, MR discussions, and ADRs, kept fresh incrementally (only changed files re-embedded) by the event bus. Enables natural-language and similarity retrieval — the RAG substrate an agent needs for "where is auth-token validation" or "find code like this." Extends the `search-service` beyond lexical `tantivy`. *Removes: cold-start context hunting.*
4. **Rationale Graph.** Connects entities the platform *already* has — `COMMIT → MERGE_EVENT → MR_REVIEW → MR_COMMENT → TASK_REFERENCE` — plus a new first-class **`DECISION_RECORD`** (ADR) entity, into a traversable "why" graph. Answer "why does this line exist?" by tracing code → the MR that introduced it → the review discussion → the linked ticket → the architectural decision. *Removes: lost "why," re-proposing rejected ideas.* (Cheap — mostly joins over existing data.)
5. **Provenance & Outcome Ledger.** First-class, immutable record of **who/what authored each change** (`author_kind = human | agent`, `model_id`, `session_id`, `prompt_hash`) — a governance requirement enterprises will demand ("show every AI-authored change that touched billing") — *and* the **outcome** of each change (merged-as-is / revised-how-much / reverted / linked-to-incident / broke-CI). The outcome half is the learning signal that lets agents and teams actually improve. Fed by `MERGE_EVENT`, `CHECK_RUN`, and a new revert/incident linkage. *Removes: no feedback loop; adds AI-governance.*
6. **Ephemeral Agent Workspace.** On-demand, isolated checkout + build + test environment — **reusing the exact Kubernetes Job + Kata isolation designed for CI** (§3.3 Phase 6, §4 Phase 4). An agent gets a sandbox to validate a proposed change (run the tests, see it compile) before opening an MR, and it touches nothing shared. *Removes: nowhere to safely act — turns read-only assistance into real, verified work.*

**Model- and vendor-agnostic, exactly like storage and the broker.** Nothing here hardcodes one AI provider:

```rust
// crates/intelligence/src/lib.rs — swap the model without touching callers, like ObjectStorage/BlobStore.
#[async_trait]
pub trait Embedder: Send + Sync {
    async fn embed(&self, chunks: &[TextChunk]) -> Result<Vec<Embedding>>;
    fn model_id(&self) -> &str;   // recorded alongside every vector for reproducible re-indexing
}
#[async_trait]
pub trait InferenceProvider: Send + Sync {           // for summaries, NL→query, review assist
    async fn complete(&self, req: InferenceRequest) -> Result<InferenceResponse>;
}
#[async_trait]
pub trait VectorIndex: Send + Sync {                  // pgvector by default; Qdrant/etc. swappable
    async fn upsert(&self, ns: RepoId, items: &[VectorItem]) -> Result<()>;
    async fn query(&self, ns: RepoId, v: &Embedding, k: usize, filter: AclFilter) -> Result<Vec<Hit>>;
}
```

Default to the **latest Claude models** (e.g. Claude Sonnet 5 for indexing-scale summarization, Opus 4.8 for deep reasoning) behind `InferenceProvider`; **pgvector** as the default `VectorIndex` (reuse Postgres — on-brand with §4.12, with a dedicated store like Qdrant a config swap when embedding volume warrants it).

**Two non-negotiable guardrails (both are §9 risks):**
- **Retrieval is permission-filtered, always.** Every semantic/graph/provenance query passes through the same casbin decision (§4.4a) as a direct read — an embedding index that ignores ACLs is a cross-repo *data-leak*, not a feature. The `AclFilter` on `VectorIndex::query` is not optional.
- **AI-inferred content is labeled and never silently authoritative.** An AI-written summary, an inferred rationale, or an agent-proposed decision record is distinguishable in the data model from human-authored ground truth — the platform records *provenance of assertions*, not just of code.

**Schema additions (small, mostly linking existing entities):**

```mermaid
erDiagram
  USER ||--o| AGENT_PRINCIPAL : "may own/operate"
  AGENT_PRINCIPAL ||--o{ AUDIT_EVENT : "every action audited"
  AGENT_PRINCIPAL ||--o{ CAPABILITY_GRANT : "scoped, revocable"
  COMMIT ||--o{ CHANGE_PROVENANCE : "authored by (human|agent)"
  CHANGE_PROVENANCE ||--o| CHANGE_OUTCOME : "resolves to"
  MERGE_REQUEST ||--o{ DECISION_RECORD : "may capture"
  DECISION_RECORD ||--o{ COMMIT : "explains"
  REPOSITORY ||--o{ CODE_SYMBOL : "indexed (SCIP)"
  CODE_SYMBOL ||--o{ SYMBOL_REF : "defined/referenced at"
  REPOSITORY ||--o{ EMBEDDING_CHUNK : "vector-indexed (ACL-scoped)"
```

**Why this is safe to add without disturbing anything:** it introduces no new dependency edge *into* `git`, `storage`, or `auth` — the `intelligence` crate depends on `metadata` + the event bus + the (optional) inference traits, and is consumed only through the API gateway and MCP. If the whole layer were deleted, the git platform underneath is unchanged. It is the cleanest possible expression of Principle 8.

---

### 4.14 Architecture Model & Conformance

A C4 architecture diagram checked into a repository as a plain markdown/mermaid file is a picture: it can only be looked at, and it drifts silently from the real code within months. What makes it a **model** instead is that every element carries a real binding — a repository, a path glob, a deployment address — so the platform can *compare* the declared architecture against real facts, not just render it.

```mermaid
flowchart LR
  yaml["architecture.yaml\n(in the repository, source of truth)"] -->|"imported on push"| proj["Postgres projection\n(arch_model / arch_element / arch_binding / arch_relation)"]
  proj --> diagram["C4 diagram\n(clickable — element → repo/path)"]
  proj --> conf["Conformance check"]
  scip["SCIP index (§4.13, per-repo)"] -->|"L3: intra-repo references"| conf
  inv["Deployment inventory\n(parsed, WASM-adapter-swappable)"] -->|"L2: inter-service addresses"| conf
  conf -->|"drift → check run"| gate["Merge Gate (§4.2a)\n(existing — no new integration point)"]
```

**Two independent fact sources, because they answer different questions.** SCIP (§4.13) sees symbol references *within* a repository — it cannot see that `BILLING_SERVICE` calls `LEDGER_SERVICE` over HTTP, because no symbol connects them. The deployment inventory can: a service's own connection string names another service's real address, which the platform already has to know per `DEPLOYMENT_UNIT`. Conformance therefore runs two independent comparisons (L3 against SCIP, L2 against inventory addresses) rather than one, and neither is optional for the other's sake.

**The `crates/plugin` boundary applies here exactly as designed, not as "an app store."** The instinct to make this whole capability a WASM plugin (à la a GitHub App) runs directly into §4.5's own design: the WASM host has **zero host imports**, which is what makes its sandboxing real. The model needs the org-hierarchy authorization (§4.4a), the Merge Gate (§4.2a), and the job-lease scheduler (§4.3) — none reachable from a no-import sandbox. The plugin boundary instead sits between the **normalized model** (core, needs all three) and the **inventory dialect** (a WASM adapter, pure bytes-in/bytes-out, no different from any other §4.5 use) — swapping *how a vendor's inventory format is read*, never anything downstream of that.

**Findings are reported, never enforced by conviction.** Default `conclusion = neutral` on the `architecture/conformance` check run — visible, non-blocking — with an explicit opt-in for a repository to make it gate the Merge Gate. A repository with no SCIP index reports "not checked," never a false "clean."

**Architecture elements have an optional external identity.** A model may declare an
author-controlled `id` (for example `ARCH-BILLING`) beside an element's display `name`.
The projection preserves that identity when the name changes, and exposes it through the
read API. Older name-only models remain compatible; cross-domain links such as OpenSpec
capabilities and impact analysis must use an explicit stable ID, never a database UUID or a
display name.

**Full design, all 20 accepted decisions, and the security requirements this section is bound by:** `tasks/architecture-model-plan.md` (§8 decisions, §10 security requirements) — companion reviews in `tasks/architecture-model-feasibility-review.md`, `tasks/architecture-model-test-plan.md`, `tasks/architecture-model-security-review.md`. Task tracking in `tasks/phase-8-architecture-model.md` / `tasks/phase-8-context.md` per this project's own `IMPLEMENTATION_PRINCIPLES.md` §5.

---

### 4.15 Specification & Traceability

Phase 8 gives the platform a model of what a *repository* looks like. Phase 9 gives it an engineering entity **above the repository**: a **System** — a multi-repository engineering boundary with its own specifications, requirements, and changes — so an AI agent can work from the system's engineering model instead of rebuilding it from source on every task. `explain_commit` (§4.13) already answers "why does this code exist" through commit → MR → reviews → tasks → decisions; this section adds the chain's missing top node, the requirement.

**System is a typed organization node, not a second hierarchy.** `organization.kind ∈ {ORGANIZATION, GROUP, SYSTEM}` — a `SYSTEM` node reuses the existing org `ltree` + casbin authorization rather than standing up a second membership model. A System's actual composition — which repositories implement it — is a separate, explicit relation, `system_repository (system_id, repo_id, role)`, deliberately *not* derived from the org tree: a shared library wired in as a submodule must be able to participate in several Systems at once, which a tree-derived membership cannot express. Membership is a claim, not a grant — listing ACL-filters per repository, and adding one requires `admin` on that repository, not on the System, so a System can never be used to pull a repository's contents into view without independently holding standing on it.

**Git is the source of truth; Postgres is a projection.** Specs live in the System's own spec repository (`system_repository.role = SPEC`) as OpenSpec-shaped markdown under `openspec/specs/` and `openspec/changes/`, imported into Postgres on push using the same `source_sha`/`last_good_sha`/`parse_error` shape §4.14's architecture projection already established — a broken push records the error and never destroys the last good projection. This makes a spec change reviewable in the same MR as the code implementing it, the whole point of spec-driven development, and gives OpenSpec compatibility for free: the projected files are the real OpenSpec files.

**Requirements carry stable, platform-allocated identity.** An ID (`REQ-REL-001`) is carried in markdown as an HTML comment next to the heading — invisible when rendered, ignored by any markdown parser, and (unlike a path+heading derived key) it survives the heading being renamed. IDs are allocated by the platform and never reused; a requirement is not owned by any one repository, since `REQ-REL-042` exists independently of how many repositories end up implementing it.

**`spec_change` and `repository_change` are separate entities, not one.** A `spec_change` is the system-level unit of change (deltas against requirements); each repository it touches gets its own `repository_change` row with its own lifecycle (`PLANNED → READY → IN_PROGRESS → COMPLETED → VERIFIED → MERGED`), reconciled on reimport rather than replaced wholesale so execution progress survives an unrelated spec edit. This is 1:1 for a single-repository System today, but the model is 1:N from the start — collapsing them would cost a rewrite the day a change spans more than one repository, which for this platform's own primary validation target (a real 16-repository system) is the common case, not the exception.

**"Engineering Intelligence Layer" is the umbrella term**, not a new component: it names the layer formed by `architecture` (§4.14), `spec` (this section), `intelligence` (§4.13's code intelligence), and the agent-facing context they jointly expose over MCP — the thing an AI agent actually queries, of which this section's subsystem is one part.

**Full decision register and the audit that scoped this phase:** `tasks/phase-9-context.md` (decisions D1–D20). Task tracking in `tasks/phase-9-specification-traceability.md`.

---

## 5. Technology Stack Matrix

| Domain | Crate / Tool | Why |
|---|---|---|
| Async runtime | `tokio` | De facto standard; everything below is built assuming it |
| HTTP / REST / middleware | `axum` + `tower` | Shares middleware (auth, tracing, rate-limit) with `tonic` via `tower` |
| gRPC | `tonic` | Internal service-to-service calls once split out of the monolith |
| GraphQL | `async-graphql` | Mature, works natively with `axum` |
| Git — server transport | **`git` binary (subprocess)** — primary at launch | Neither gitoxide nor libgit2 ships a production git server; the `git` binary is what every shipping host uses for `upload-pack`/`receive-pack` (§6) |
| Git — in-process plumbing | **`gitoxide` (`gix`)** — reads, graph, diff, blame, merge-base | Fast pure-Rust plumbing with no subprocess per call; the long-term migration target for transport too, adopted incrementally behind `GitBackend` (§6) |
| Git hot-path storage | **`RepositoryStorage`** — POSIX filesystem (local NVMe / CephFS / NFS) | gitoxide mmaps packs and does small random reads; object stores are the wrong latency profile for this (§4.9) |
| Blob storage (LFS/artifacts/cache) | **`BlobStore`** over `opendal` | ~30 backends behind one operator; the large/write-once/latency-tolerant pattern object stores are built for (§4.9) |
| SSH transport | `russh` | Pure Rust SSH server implementation |
| Secrets | `SecretStore` trait — Vault impl + KMS-envelope impl | Secret values never in Postgres plaintext; envelope encryption with a KMS-held KEK (§4.10) |
| Metadata / SQL (runtime queries) | `sqlx` | Compile-time checked queries; one trait implementation targets both Postgres and SQLite |
| DB migrations | **Liquibase** (native-image CLI — no JVM needed at deploy time) | Changelog-based (SQL format), with checksum validation, preconditions, and rollback tags that `sqlx migrate`/`refinery` don't provide; decouples schema governance from the app's release cadence, which also suits DBA-owned change review |
| AuthN — enterprise path | `jsonwebtoken` + JWKS cache (`reqwest`) | Verifies Keycloak-issued JWTs; LDAP/OIDC/SAML/Kerberos federation is entirely Keycloak's responsibility, not platform code |
| AuthN — git protocol path | `jsonwebtoken` (self-issue) + `argon2` (PAT hashing) + `russh` (SSH pubkey match) | Covers clients that can't do a browser OIDC redirect; converges on the same JWT claim shape as the enterprise path |
| Authorization | `casbin-rs` | Off-the-shelf RBAC + ABAC policy engine with hierarchical role resolution (§4.4a), avoids hand-rolled permission logic |
| Event bus | `rdkafka` (Kafka protocol) — Redpanda by default, swappable to Kafka/WarpStream | Durable, replayable domain-event log feeding search/audit/notification/commit-indexing; wire-protocol portability across brokers (§4.2) |
| Cache | `redis` / `fred` | Rate-limiting counters, JWT revocation cache — deliberately **not** used for coordination (§4.3) |
| Distributed coordination | Postgres advisory locks (`pg_try_advisory_xact_lock`) + a `JOB_LEASE` table | Repo-maintenance mutual exclusion and leader-less scheduled-job dedup (Mirror Service) — reuses Postgres rather than adding Redis/etcd as a second coordination subsystem; xact-scoped locks are safe under PgBouncer transaction pooling, unlike session-scoped `pg_advisory_lock` (§4.3, §9) |
| Full-text search | `tantivy` | Pure Rust, Lucene-equivalent; fits `search-service` directly |
| Outbound webhook signing | `hmac` + `sha2` | HMAC-SHA256 signed payloads (GitHub/GitLab-style `X-Hub-Signature`) — the sole default trigger path to external CI/CD, so integrity matters (§4.2a) |
| External CI/CD integration | None — plain HTTPS | Jenkins (Generic Webhook Trigger / Git plugin) and ArgoCD (native webhook + Application manifests) both consume a signed webhook and the generic Commit Status API directly; no platform-side Jenkins/ArgoCD crate exists (§4.2a) |
| CI executor *(optional, Phase 6 only)* | `kube` (Kubernetes Jobs only) | Not part of the default build — see §3.3. If built: every service already runs in k8s, and a Job *is* "run this container to completion," no Docker socket needed |
| Plugin sandbox | `wasmtime` | Safe, cross-platform WASM plugin execution |
| MR diff rendering | `gix::diff` (tree diff) + `similar` crate (line/word-level) | Tree diff comes from the git engine already in use; `similar` is the standard pure-Rust text-diff crate for turning that into a readable side-by-side/inline view |
| Merge execution | `git` binary at launch → `gitoxide` once proven (P2-T1a) | Same two-layer rule as transport (§6) — complete/correct at launch, migrate in-process later; not a launch risk |
| Mirror scheduling | `tokio-cron-scheduler` | Cron-style scheduling for pull-mirrors, in-process, no extra service |
| Task reference extraction | `regex` (org-configurable patterns) | Commit-message/MR-description scanning for external task references (§4.8) |
| Agent protocol | MCP server (Model Context Protocol) | Exposes platform capabilities as typed tools so any AI agent consumes them without HTML scraping (§4.13) |
| Code intelligence | SCIP/LSIF indexers (per language) | Precise defs/refs/call-graph/ownership as a read-model — standards-based, not bespoke (§4.13) |
| Embeddings / vectors | `Embedder` + `VectorIndex` traits; `pgvector` default | Semantic retrieval; model- and store-agnostic like storage/broker, pgvector reuses Postgres (§4.12, §4.13) |
| LLM inference | `InferenceProvider` trait; default latest Claude (Sonnet 5 / Opus 4.8) | Summaries, NL→query, review assist — vendor-agnostic behind a trait, swappable (§4.13) |
| Config | `figment` | Layered config (file + env + defaults), typed |
| Observability | `tracing` + `tracing-subscriber` + OpenTelemetry (`opentelemetry-otlp`) | Structured tracing across service boundaries |
| Metrics | `metrics` + Prometheus exporter | Standard scrape-based metrics |
| CLI | `clap` | `apps/cli` and `apps/migration` entry points |
| Integration testing | `testcontainers-rs` | Real Postgres/MinIO/NATS in CI, not mocks |

---

## 6. Git Engine Decision

**"Git engine" is not one decision — it's two, at two different layers, and the right answer differs per layer.** Conflating them is the mistake most git-hosting write-ups (including earlier drafts of this one) make. Separate them:

| Layer | What it does | Who is good at it |
|---|---|---|
| **Server transport** | serve `upload-pack`/`receive-pack`, protocol v2 negotiation, sideband, ref advertisement, over Smart-HTTP/SSH | **The canonical `git` binary.** *Neither* gitoxide *nor* libgit2 ships a production git **server** — server transport is not in either library's mandate. Every shipping host (Gitea/Forgejo, GitLab Gitaly) gets it from the `git` binary. |
| **In-process plumbing** | read objects, walk the commit graph, diff, refs, blame, merge-base, commit indexing | **gitoxide.** This is its home turf — fast, pure-Rust, no subprocess per call; `cargo` ships it in production. |

**The decision, therefore:**

- **`git` binary = the primary server-transport engine at launch.** One subprocess *per clone/fetch/push* (coarse-grained, battle-tested at massive scale — not a hack, it's the universal pattern). This retires the single biggest schedule risk in the program: serving pushes and clones correctly on day one.
- **gitoxide = the in-process plumbing engine** for everything read-shaped — graph walks, diffs, ref inspection, blame, the §4.8 commit indexer — where a pure-Rust library genuinely wins over spawning a process per operation.
- **`GitBackend` is the seam** (§3.4). As gitoxide's server surface matures, transport methods (`upload_pack`/`receive_pack`) migrate in-process **one at a time, behind the trait, with no redesign** — the long-term direction is more gitoxide, adopted incrementally as it earns each promotion.

**Why this is *not* the "two competing engines" antipattern.** That antipattern is two libraries doing the *same* in-process object I/O and diverging on edge cases. This is two tools at *different layers* — transport (subprocess) vs. plumbing (in-process) — which is exactly how every production git host is actually built. They never touch the same operation, so there is nothing to diverge.

| Option | Role | Rust-native | Verdict |
|---|---|---|---|
| **`git` binary (subprocess)** | Server transport (upload-pack/receive-pack), and operational tasks (gc/fsck/integrity) | No (orchestrated *by* Rust) | **Chosen — primary transport engine at launch.** Proven, complete, zero research risk. Still a "Rust-first" platform in the sense Gitea is a "Go project." |
| **gitoxide (gix)** | In-process plumbing: reads, graph, diff, blame, merge-base, indexing | Yes | **Chosen — plumbing engine, and the long-term migration target for transport too.** |
| **libgit2 (git2-rs)** | — | Bindings only | **Rejected.** C FFI against the pure-Rust goal, and it *also* has no git server — so it solves nothing the `git` binary doesn't, while adding the two-in-process-libraries trap. |
| **GitBundle as foundation** | — | Depends | **Rejected as the cornerstone.** `GitBackend` isolates the choice enough to borrow ideas later. |

**Merge (§3.3) is its own layered call.** Three-way merge starts on the `git` binary too (complete, correct), and migrates to gitoxide's merge machinery once P2-T1a confirms it's ready — same seam, same incremental-promotion pattern as transport.

**P0-T2 is a decision gate, but a lower-stakes one now.** Because launch transport rides the `git` binary, the spike is no longer "can we ship at all on gitoxide" — it's "how much can gitoxide take over in-process, and how fast." It measures gitoxide against the `git`-binary baseline on: large-monorepo graph walks/diffs, the storage bridge onto `RepositoryStorage` (§4.9), and server-transport readiness. Outcomes, decided in writing:

1. **gitoxide plumbing bridges onto `RepositoryStorage` cleanly** → adopt it for all read-shaped operations immediately (the expected case — this is its strength).
2. **gitoxide's server transport is already good enough** → adopt it in-process ahead of schedule; the `git` binary stays as the operational escape hatch.
3. **gitoxide can't bridge onto `RepositoryStorage` acceptably even for reads** → escalate; a foundational finding, far cheaper to learn in P0 than later. Transport is unaffected regardless (it's on the `git` binary).

The point of the layered split is that **no single spike outcome can stall the program** — launch capability never depended on gitoxide's least-mature surface in the first place.

**Gate outcome, decided 2026-07-27 (PFIX-5 / the carried-forward `P0-T3a`; full reasoning and numbers in `tasks/phase-fix-context.md`): outcome (1), conditionally.**

Measured on a synthetic 50,000-commit / 1.45 GiB bare repo (`scripts/bench/generate_corpus.sh`, reproducible; bench in `apps/xtask -- bench-storage`), comparing `gix` in-process against the `git` binary:

- **`gix` walks all 50,000 commits on 1.9 MiB of owned heap** (`RssAnon` — the metric §4.9's "never load the whole object into owned `Bytes`" actually names), **~5x less than the `git` binary's own 9.6 MiB for the identical walk**, at wall-clock parity (~200ms both). Ref reads and tree diffs stay under 1 MiB owned heap; the tree diff is ~2x faster than shelling out. Total RSS runs ~1.45 GiB for *both* engines — that is the mmap'd pack paged in by the OS, shared and evictable, and is not a memory cost in the sense that matters.
- **Adopt `gix` for read-shaped in-process operations** — graph walks, diffs, ref inspection, blame, the §4.8 commit indexer. The memory pathology that could have blocked this is measured absent, directly rather than by proxy.
- **Outcome (3) is ruled out.** No escalation.
- **Outcome (2) is _not_ addressed — server transport was not measured at all.** The `git` binary remains the transport engine; nothing here moves that decision. Do not read this gate outcome as transport clearance.
- **Conditional on:** the bench exercised `gix` opening the repo directly, **not** `RepositoryStorage`'s object methods, so "bridges onto `RepositoryStorage` cleanly" is proven only for the path-resolution half (which PFIX-2 put on the hot path). The corpus also has no blob deltas (incompressible random content), no merge commits (so `merge-base` is unmeasured), one ref, and clone/fetch pack generation was not benchmarked. See §9 risk #1.

---

## 7. Workspace Layout

```
workspace/
    crates/
        common/          # errors, ids, tracing setup — depended on by everyone
        storage/          # RepositoryStorage (POSIX FS) + BlobStore (OpenDAL) traits — two access patterns (§4.9)
        secrets/          # SecretStore trait — Vault + KMS-envelope impls (§4.10)
        metadata/          # MetadataRepository trait + sqlx (Postgres/SQLite)
        git/               # GitBackend: git-binary transport engine + gitoxide plumbing engine (§6); depends only on storage + common
        auth/              # IdentityProvider impls + casbin authorization
        ci/                # OPTIONAL, Phase 6 only — PipelineExecutor, DSL parser, DAG scheduler; not in the default build
        runner/            # OPTIONAL, Phase 6 only — Kubernetes Job executor; not in the default build
        registry/          # OCI + generic artifact/package registry
        search/            # tantivy-backed indexing and query
        audit/             # append-only audit event sink
        notification/      # webhook/email/chatops delivery
        cluster/           # node membership/observability only — coordination is Postgres advisory-lock leases (§4.3), no bespoke lock service
        plugin/            # Plugin trait + wasmtime host
        review/            # merge requests, diffs, reviews, comments, merge execution, status checks
        mirror/            # scheduled push/pull mirrors to/from external git remotes
        intelligence/      # Phase 7 — code-intel graph, embeddings, rationale/provenance read-models; Embedder/InferenceProvider/VectorIndex traits (§4.13)
        agentgw/           # Phase 7 — MCP server, agent principals & capability tokens, ACL-filtered retrieval (§4.13)
        architecture/      # Phase 8 — C4 model projection, glob-bound elements, L2/L3 conformance checking (§4.14)
    apps/
        server/            # composition root: wires all crates into the running platform
        ci-controller/      # OPTIONAL, Phase 6 only — not built unless external CI/CD proves insufficient (§4.2a)
        cli/               # admin/dev CLI
    integrations/
        keycloak/          # JWKS fetch/cache + optional admin-API sync — no LDAP/OIDC/SAML/Kerberos code here
        s3/ nfs/ azure-blob/ gcs/      # thin OpenDAL config presets, not bespoke clients
        postgres/ sqlite/
    db/
        changelogs/        # Liquibase SQL changelogs — versioned schema, applied by the CI/deploy pipeline, not by app code
```

This matches the README's original layout, with `common`, `search`, `cluster`, and `plugin` promoted to first-class crates since §4 depends on them directly. Schema migration is deliberately **not** a Rust crate — Liquibase changelogs live in their own directory and run as a deploy-pipeline step, independent of the application binary's release cadence.

---

## 8. Delivery Roadmap

| Phase | Scope | Key Deliverables |
|---|---|---|
| **0 — Foundation** | Single-node, **git only** | **P0-T2 decision gate first** (§6): measure how much gitoxide plumbing can take over vs. the `git`-binary baseline. Then: workspace scaffolding; `GitBackend` with **git-binary transport + gitoxide plumbing**; Smart HTTP; `RepositoryStorage` on local filesystem (the hot-path bridge, §4.9); Postgres/SQLite metadata + Liquibase changelogs; JWT + local-password dev path (no Keycloak yet); REST API; **UI workstream begins** (browse/auth shell — not a one-liner). No CI/CD, no review workflow yet |
| **1 — Enterprise Core** | AuthN/Z, storage breadth, org structure, forks, secrets | Keycloak JWT verification; PAT + SSH key auth; hierarchical orgs (`ltree`) with `casbin-rs` inheritance + decision caching (§4.4a); forks via `ForkAwareRepositoryStorage` (§4.6); `BlobStore` on S3/MinIO + CephFS/NFS for shared `RepositoryStorage` (§4.9); `SecretStore` + KMS-envelope for mirror/webhook creds (§4.10); branch protection & repo ACLs; audit service with per-consumer dead-letter (§4.2); signed outbound webhook delivery with retry/dead-letter (§4.2a) |
| **2 — Review & External CI/CD** | Merge requests, CI/CD integration (no in-house engine) | `review-service` — diffs, comments, approvals, merge execution (git-binary at launch, gitoxide once P2-T1a proves it, §3.3/§6); commit/branch indexing, commit comments, and task-tracker linking (§4.8); generic Commit Status API; Jenkins integration (webhook trigger + PAT clone + status POST); ArgoCD integration (webhook + deploy-key clone + status POST); Merge Gate wired to generic status checks (§4.2a) |
| **3 — Scale-Out** | Clustering, mirroring | `cluster-service` (membership/observability — no sticky routing, no repo-routing responsibility, §4.3); `tantivy` search; SSH transport via `russh`; `mirror-service` for push/pull mirrors to external remotes, using the Postgres `JOB_LEASE` claim pattern for leader-less scheduling (§4.7) |
| **4 — Advanced Enterprise** | Depth | WASM plugin marketplace; partial clone/promisor remote; Kata Containers `runtimeClass`, ready for Phase 6 CI jobs if that phase is ever built |
| **5 — Geo-Replication** | Multi-region | Single write-region + regional Postgres read replicas and replicated object storage (§4.7); explicitly out of scope until Phases 0–4 are stable — this is a distinct design effort, not an extension of §4.3's single-region cluster |
| **6 — In-House Pipeline Engine** *(optional — build only if Jenkins/ArgoCD prove insufficient)* | Native CI/CD | Pipeline DSL + DAG scheduler; CI Controller with the Kubernetes Job executor and Postgres job-claim dedup (§3.3, deferred design); plugs into the same `MR_STATUS_CHECK` table Phase 2's Merge Gate already reads — no changes needed there |
| **7 — Code Intelligence & Agent Substrate** | Make the platform first-class for AI agents & code onboarding (§4.13) | Agent Gateway (MCP) + agent principals with capability-scoped tokens; SCIP code-intelligence graph; semantic/embeddings index (`pgvector`, model-agnostic); rationale graph over existing review/task data + `DECISION_RECORD`; provenance & outcome ledger; ephemeral agent workspaces (reusing Phase 4/6 k8s Job + Kata). All event-fed read-models behind the API/plugin boundary — zero coupling into git. Cheap early wins (MCP over existing REST, provenance tags) can land opportunistically from Phase 2 |

Each phase is shippable on its own — Phase 0 is already a usable single-node Git host; later phases add enterprise breadth without revisiting the trait boundaries established on day one. Phase 6 is a ready design, not a commitment — the goal is for it to stay unbuilt for as long as external CI/CD keeps meeting the need.

---

## 9. Risks & Open Questions

- **[#1] Serving git objects at acceptable latency — the storage-physics risk (§4.9).** Bigger than merge. Git's hot path is thousands of small random reads plus mmap'd packs, which is why `RepositoryStorage` is filesystem-backed, not S3. The residual risks: (a) bridging gitoxide's object database onto the `RepositoryStorage` trait cleanly, and (b) shared-filesystem (CephFS/NFS) performance and correctness under the concurrent, multi-node access §4.3 assumes. Both are load-bearing and must be exercised with realistic repo sizes — not discovered when a customer clones a 10GB monorepo. If shared-FS latency disappoints, the fallback is repo-affinity-to-node with local NVMe (reintroducing a routing constraint the stateless model avoided) — a known, costed retreat, but one to decide deliberately.
  - **Status as of 2026-07-27 (PFIX-5) — partially measured; the risk is smaller and better-characterised, but does not close.** What is now measured on a 50k-commit / 1.45 GiB repo (§6's gate outcome): gitoxide itself reads at this scale with no memory pathology — 1.9 MiB owned heap for a full-history walk, ~5x leaner than the `git` binary, at wall-clock parity. That retires the *precondition* to (a): "is gix even viable here" is answered yes.
  - **Still open, and not to be mistaken for measured:** **(a)** the bridge itself was never exercised — the bench drove `gix` against the repo directory, not `RepositoryStorage::open_pack`/`read_object_range`. Note that `read_object_range`'s owned-`Bytes` return is exactly the shape that could reintroduce the copying cost the measurement just showed absent, so the bridge's cost is genuinely unknown, not assumed-fine — **still true after P1-10** (below), whose shared-FS tests drive `write_object`/`read_object_range` directly, never through `gix`. Also unmeasured: clone/fetch pack generation (the highest-volume hot path), `merge-base`, blob delta-chain resolution, and ref listing at realistic ref counts — the PFIX-5 corpus structurally cannot exercise the first three.
  - **Update, 2026-07-30 (P1-10; correction to "(b)" above, per Finding 9 of the 2026-07-30 review).** Shared-filesystem behaviour is no longer entirely unmeasured, but what was measured needs its qualifier stated precisely: real NFS/CephFS was unreachable without root in the sandbox this ran in (confirmed by hand, not assumed), so P1-10 substituted a real, unprivileged, FUSE-mediated, network-transported filesystem (`sshfs`) — genuinely real latency and caching behavior, but not NFS's specific close-to-open consistency protocol. Measured on `sshfs`: `RepositoryStorage`'s contract suite passes over the real mount; two real nodes' concurrent pushes to the same repo, over the real lease, do not corrupt it; a lease genuinely serializes concurrent writers; a lease-holder's writes are visible to the next holder; reads (clone) are not blocked by a held write lease and keep serving through a real Postgres outage. **Still open:** validation on real NFS/CephFS specifically — see the Phase 1 exit criteria below, carried forward explicitly rather than considered satisfied by the substitute.
- **[#2] gitoxide server-side / merge maturity — de-risked by the two-layer split (§6).** The former "sole engine on its least-mature surface" risk is gone: launch transport and merge ride the `git` binary (complete, correct), and gitoxide is adopted in-process incrementally behind `GitBackend` as P0-T2/P2-T1a prove each surface ready. The residual risk is now *upside timing* — how fast gitoxide can be promoted — not "can we ship." No single spike outcome can stall the launch, because launch never depended on gitoxide's weakest area.
- **No built-in identity provider for standalone/dev installs** — delegating all enterprise AuthN to Keycloak (point 4) is correct for the target deployment, but a install with no Keycloak in front (evaluation, small team, CI sandbox) needs *some* login path. Phase 0's local-password dev path covers this; it must stay clearly labeled non-enterprise so it doesn't quietly become a second supported auth mode.
- **[#1b] Write serialisation under cluster load — restated 2026-07-28.** The original wording here (load-test the Postgres `UPDATE ... WHERE old_oid = $1` ref CAS) described a mechanism that never existed in the code: while transport rides the `git` binary, `receive-pack` writes refs itself (§3.3). The corrected design serialises writers with a **Postgres lease on `repo_id`** rather than arbitrating a race — so the residual risks are these, and they are different in kind:
  - **Lease throughput and latency on the write path.** One short transaction per push against a single write primary (§4.12). Reads take no lease, so the ceiling is push-rate, not request-rate — but it *is* a ceiling, and it needs load testing under monorepo-scale push traffic before Phase 3. **Postgres unavailability now rejects pushes** (reads unaffected); that is an accepted, deliberate cost, not an oversight.
  - **Lease correctness — a gate on clustering, and P1-10 owns it.** Two things must hold and neither is assumed: that the lease genuinely serialises concurrent pushes from different nodes to the same repository, and that a lease-holder's writes are visible to the next holder (close-to-open consistency on the shared filesystem). A bug here loses ref updates *silently*, which is why P1-10 gates clustering rather than measuring it. **Update, 2026-07-30 (P1-10; Finding 9 of the 2026-07-30 review):** both proved true, over the real (if `sshfs`-substituted — see risk #1's status block above) shared filesystem, including the inconvenient result that a corruption test also passed with the lease deliberately bypassed — recorded rather than read as "the lease is unnecessary," since the test's real job is catching corruption when it happens, not manufacturing it on demand.
  - **What is deliberately no longer a risk:** cross-node atomicity of `O_CREAT|O_EXCL`. We stopped depending on it precisely because it is unreliable on NFS and absent on S3-as-filesystem mounts. Shared-filesystem deployments that do depend on it (Bitbucket DC, Gitea-on-NFS) carry that fragility; GitHub and GitLab avoid it by electing a single writer per repository — the same idea this design adopts, minus their local-disk replication, which does not scale to thousands of nodes holding large repositories.
- **Advisory-lock scope vs. connection pooling** — `pg_try_advisory_xact_lock` (§4.3) is the right choice specifically *because* it's safe under PgBouncer transaction-mode pooling; a naive session-scoped `pg_advisory_lock` would silently misbehave under that same pooling (the lock's session can be handed to a different client mid-hold). Worth a explicit integration test in Phase 1 that exercises the claim-and-lease pattern against the actual pooled connection setup, not just against a direct Postgres connection in dev.
- **Kafka at-least-once delivery** — any consumer that *acts* on an event, not just re-displays state, needs its own idempotency boundary (§4.2); the commit/branch indexer (§4.8) gets this for free via upsert-by-SHA, but this needs deliberate attention wherever a future consumer's action isn't naturally idempotent.
- **`ltree` at scale** — indexed ancestor/descendant queries are fast, but deep reorganizations (moving a subgroup with thousands of descendants to a new parent) rewrite every descendant's path; worth a load test against the largest anticipated org tree before Phase 1 ships.
- **Webhook delivery is the sole CI/CD trigger path (§4.2a)** — there is no fallback polling by default, so a dropped or unretried webhook means a build silently never starts. Notification Service's retry/backoff, dead-letter handling, and an admin-visible delivery log are Phase 2 requirements, not later hardening.
- **External CI/CD still owns its own job/deployment state — the Check Run API (§3.3, §4.2a) narrows this gap but doesn't eliminate it.** Jenkins/ArgoCD remain the system of record for *how* a build ran; the platform now reliably captures *why* it failed via `details_json`/annotations, but a Jenkins job that crashes without reporting any final status still leaves an MR stuck on "pending" indefinitely. Merge Gate still needs an explicit staleness policy (a configurable timeout after which a stuck "pending" check is surfaced as stale/failed) — richer metadata on the happy path doesn't remove the need to handle the no-report-at-all path.
- **gitoxide merge-algorithm maturity** — no longer a launch blocker (merge runs on the `git` binary at launch, §6), but still the gate for *migrating* merge in-process. P2-T1a decides whether gitoxide's merge machinery is ready; until it is, the `git`-binary path ships. This is a "when do we get the pure-Rust win," not "can we merge at all," question.
- **Fork network storage growth** — `ForkAwareRepositoryStorage` keeps forks cheap to *create*, but a long-lived, actively-diverging fork accumulates its own objects indefinitely; there's no automatic "fold back into the network root" compaction in the initial design. Worth a retention/GC policy once real fork usage patterns are observed, not before.
- **Geo-replication consistency** — explicitly deferred to Phase 5 (§4.7); flagged here so it isn't quietly assumed to be "mostly done" once regional read replicas exist. Multi-writer support is a different, harder problem than what Phases 0–4 build.
- **Cross-store restore consistency (§4.11)** — refs (Postgres), git objects (`RepositoryStorage`), and blobs (`BlobStore`) have independent backup schedules; restoring them to mismatched points can produce refs pointing at absent objects (corruption). Mitigated by the objects-lead-refs ordering rule and a mandatory `fsck`-on-restore, but this must be a *tested* DoD (P3), not documentation — untested DR is un-DR.
- **Secret-value handling (§4.10)** — the `SecretStore`/KMS-envelope design keeps plaintext out of Postgres, but it's only as strong as the KMS/Vault grant model and the audit on every decrypt. **Implemented P1-11** (real envelope encryption, real Vault dev-mode Transit, real per-resolve audit event, verified by DB inspection and by breaking — see `tasks/phase-1-context.md`'s P1-11 entry for the full security-review note); the residual risk is unchanged in kind, only now concrete rather than hypothetical — the dev-mode Vault's fixed root token and in-memory storage are not a real deployment's grant model, and no caller exists yet to prove the audited-decrypt property under real access-pattern load. Revisit once P1-14/Phase 6 give it a first real caller.
- **Postgres single-primary write ceiling (§4.12)** — refs + metadata + policy + leases + claims all land on one write primary. Shardability-by-`repo_id` is designed in so the eventual split is mechanical, but the ceiling is real; measure it in P3-T1 and treat approaching it as a planned-work trigger, not a surprise outage.
- **Web UI is a workstream, not a feature (plan risk).** A credible GitHub/GitLab-class UI — code browse, blame, syntax highlighting, diff/review UI, admin console — is realistically 30–40% of total product effort. The plan now carries it as its own workstream (see `DELIVERY_PLAN.md`); under-scoping it back into "a minimal UI" is the most likely way this schedule silently slips.
- **Plugin API stability** — a WASM host ABI is a long-term compatibility commitment once third parties build against it; version it explicitly from the first release.
- **[Phase 7] Permission-leaking retrieval is the sharpest risk in the agent substrate (§4.13).** A semantic/graph index that answers queries without re-applying casbin ACLs will happily surface code across permission boundaries — a data breach wearing a "search result." The `AclFilter` on every retrieval path is a correctness requirement, and needs its own adversarial test suite (a low-privilege principal must never retrieve a snippet it couldn't `git show`), not just a feature flag.
- **[Phase 7] AI-content trust & provenance** — inferred summaries/rationale must be labeled and never silently promoted to ground truth (§4.13); and agent-authored changes need immutable provenance from day one, because retrofitting "who wrote this" onto history is impossible. Both are governance gates enterprises will audit.
- **[Phase 7] Embedding/inference cost & freshness at scale** — full re-embedding of a large monorepo per push is cost-prohibitive; the index must be incremental (changed-chunks only) and cost-bounded, and its freshness lag is an SLO like search (§4.8). Keep the whole layer model-agnostic (`Embedder`/`InferenceProvider`/`VectorIndex` traits) so a provider or price change is a config swap, not a rewrite.
- **[Phase 8] Inventory-derived findings can leak secrets — the sharpest risk in the conformance layer (§4.14).** Deployment inventories routinely embed credentials in connection strings; a naive L2 fact-extraction that stores or quotes a raw config value turns a `neutral` check-run into a credential leak visible to everyone with read on the target repository — a strictly *wider* audience than whoever could already read the source inventory file. Every inventory-derived value must pass through one normalization boundary (strip userinfo/query before either storage or comparison — normalizing only the stored side silently breaks L2 matching instead of leaking, which is its own, quieter failure mode) before it can appear anywhere, including a WASM adapter's own output (§4.5) — the plugin sandbox's lack of host imports says nothing about what its return value contains. Full requirement set: `tasks/architecture-model-plan.md` §10.
- **[Phase 8] SCIP-index authenticity cannot be verified.** The platform cannot recompute an uploaded SCIP index to confirm it matches the real commit — a write-capable CI credential can upload a fabricated index and have L3 conformance report clean regardless of the real code. This is an accepted, named limit, not a gap to quietly promise away: L3 conformance catches accidental drift, not adversarial evasion by someone who already holds `write`. Recording the uploader identity and asserting the target sha genuinely exists in the repo bounds the blast radius without pretending to close it.
