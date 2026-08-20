# New Features — synthesized product vision

**Source:** `tasks/improvements.md` (11 raw items), analyzed by a 4-expert panel — Platform Architect, Business Analyst, Market & Positioning Specialist, AI-Agent-Workflow Forecaster — each working independently against the real code (not the doc set) in Round 1, then cross-reading and reconciling in Round 2. Full individual reports are not preserved here (they lived in a scratch directory); this file is the synthesis, written to stand on its own.

**How to read this file:** §1 is a security finding that needs action before anything else here. §2 corrects the record — what the raw list got wrong. §3 is the converged roadmap, in order, with the reasoning that survived four independent lenses. §4 is what we're deliberately not building and why. §5 is decisions only the product owner can make, blocking parts of §3. §6 is the corrected item-by-item verdict on the original 11 items, for reference.

---

## 1. Security finding — act on this before reading the rest

No single expert found this. It only exists at the intersection of two Round‑1 findings that got combined in Round 2:

- `Decision::AllowedUnscoped` (`crates/auth/src/authz.rs:495-504`): a repository with `org_id IS NULL` is readable **and writable** by *any* authenticated principal — the policy engine is never consulted. Because the UI has no repo-creation flow at all (`POST /repos` exists as an API but nothing calls it from `web/`), in practice every repo anyone has created this way is org-less, i.e. open.
- `validate_proposed_change` (`crates/agentgw/src/lib.rs`) requires only `Action::Read` and accepts an arbitrary `image` and `command` from the caller, running it as a real Kubernetes Job.

**Composed: any holder of a valid token — human or agent — can execute an arbitrary container with an arbitrary command in the cluster.** Not "an over-privileged agent." Anyone authenticated. This is remote code execution dressed as a sandbox-validation feature.

**Minimum fix (hours):** raise the required action on `validate_proposed_change` to `Write` (or a dedicated capability), constrain `image` to an allowlist read from config, add a `NetworkPolicy` on the `ci-jobs` namespace and a per-principal concurrent-job quota. **Full fix** rides along with §3.1 below (a real capability model) but the minimum fix should not wait for it — this gets worse, not better, once §3.2 wires automatic triggering (more callers, same hole).

---

## 2. Correcting the record — what the raw list got wrong

Two of the eleven raw items misdiagnose what's actually true of the codebase. Getting this right changes what gets built.

**Item 7 ("access control is fictional — org hierarchy doesn't affect anything") is the wrong diagnosis, but the underlying feeling is correct.** Casbin enforcement is real and applied in 20+ places, including git-over-HTTP, SSH, and — checked directly — *every single MCP tool*, each of which re-queries the authorizer per resource rather than trusting a cached decision. This is not fictional. What's true, and what actually produces the "fiction" feeling:

1. **`AllowedUnscoped`** (§1) — org-less repos bypass the policy engine entirely, and since there's no UI to create a repo *with* an org, this is probably where most existing repos already live.
2. **No per-repo ACL** — a grant is resolved through org-tree path only; `Resource::Repository(id)` never reaches repo-specific policy. You cannot give a contractor access to one repository without giving them access to every repository in the org.
3. **No user/team model at all** — no `user`/`team` tables anywhere in the schema, no casbin `[role_definition]` (`g = _, _`) section, `subject` is a free-text string from a JWT. "Who has access to this repo and why" has no answer any query can give.

**Item 3 ("we don't know how agents are actually helped — maybe add Qdrant") is also a wrong diagnosis, unanimously across all four experts.** Semantic search already works: `semantic_search_commits` (an MCP tool) + `PgVectorIndex` (real pgvector/HNSW) + a local ONNX embedding model, with the identical per-hit ACL re-check every other retrieval path uses. Swapping in Qdrant is a config change behind an already-designed `VectorIndex` trait — it wouldn't move the needle today, and it actively conflicts with the memory item (one more resident process with an in-RAM index, right next to the one item 1 is complaining about). **The real gap under item 3** is corpus coverage, not storage: only commit *messages* are embedded, never file content, docs, MR discussion, or decision records — despite `ARCHITECTURE.md` §4.13 promising all four.

**Item 9 ("no webhook management") is half wrong.** The backend is complete — HMAC signing, retry/backoff, a dead-letter queue, an admin-visible delivery log, even a WASM payload-transform plugin. What's actually missing is a UI. Best value-to-effort ratio in the entire list.

**Item 1 ("~1GB memory, will grow forever") has the wrong culprit.** Measured RSS: ~594MB, dominated by *fixed* costs — the ONNX embedding model loads unconditionally at startup (even if semantic search is never used) and seven independent Kafka consumers run with untouched librdkafka defaults (64MiB buffer per partition; grep for any tuning across the whole tree returns nothing). The in-RAM tantivy index (the thing that actually *would* grow unboundedly) is metadata-sized today and isn't the current problem — but it's a real, separate one: it's also the reason code search (item 2) can't be built without first moving it to a node-local on-disk index (already written, `crates/search`'s `open_or_create`, just unused in the production startup path).

---

## 3. The converged roadmap

Each numbered item below survived independent scrutiny from at least three of the four experts, or was the specific outcome of Round-2 reconciliation. Sequencing matters — later items assume earlier ones exist.

### 3.1 One epic: "subject + scope" (not two)

The single most important Round-2 outcome. The architect's #1 priority (fix `AllowedUnscoped`, add repo visibility, per-repo ACL, a user/team model) and the AI forecaster's #1 priority (scope agent tokens down from "full rights of the issuing human," add rate-limiting, a kill-switch, MCP calls into the audit log) are **the same missing primitive**, not two competing initiatives. A contractor scoped to one repository and an agent scoped to one repository with a tool allowlist are the same shape of grant, differing only in TTL and which dimension (path/tool) it's additionally scoped by. Build once:

- Kill `AllowedUnscoped` behind a strict-mode flag; the acceptance test that matters is one that's **red without the flag** — a principal with zero bindings clones an org-less repo and gets 403.
- Repository visibility (`private`/`internal`/`public`) as one new enum resolved in `Authorizer::enforce` itself (where `AllowedUnscoped` already lives), not scattered across 20+ handlers — an anonymous principal is one new variant, not twenty new checks. Default must be `private`, enforced by a test, not a convention.
- Repo creation in the UI (the backend route already exists) with a mandatory org selection — this alone is most of what makes `AllowedUnscoped` stop mattering going forward.
- Per-repo role bindings, riding the same priority-effector casbin already uses for most-specific-wins by org-tree depth — a real extension of an existing mechanism, not a new one.
- A minimal user/team model (Keycloak-synced), because "who has access to this repo" needs to have an answer.
- On the same schema: capability-scoped agent grants (repo set, path globs, tool allowlist, TTL) — the short-lived-credential minting mechanism already exists inside `validate_proposed_change`, it just needs a scope; rate-limiting and a kill-switch on the MCP gateway; MCP tool calls landing in `audit_event`, not only in the separate provenance table.
- Migrate/backfill existing org-less repos into a real org (or a personal-namespace org-per-owner) before flipping strict mode — this is real, necessary work, not an afterthought.

**Why this is #1, from four different angles at once:** it's the one deal-breaker a security questionnaire finds immediately (BA), it's the one thing whose cost grows every day it's deferred (architect — every new org-less repo, every new un-scoped agent token, is more migration later), it's what makes the product's own headline claim ("an agent is a scoped principal") *true* rather than aspirational (market specialist — flagged this as requiring a messaging embargo until fixed), and it's the one item that is both table-stakes *and* the differentiator, simultaneously (AI forecaster's key reconciliation).

### 3.2 Wire the sandbox to the merge gate — "Agent Review & Verify"

The infrastructure already exists and is real: `validate_proposed_change` runs an actual isolated Kubernetes Job (Kata-capable) with an ephemeral, auto-revoked PAT. What doesn't exist is the wiring:

- The validation result should become a real `check_run` on the commit/MR — today it goes back to the calling agent and nowhere else, so branch protection and the merge gate never see it. This is the single cheapest, highest-leverage change identified independently by three of the four experts.
- New MCP tools so an agent can actually participate in the review cycle it started: `get_diff`, `get_merge_request`, `list_mr_reviews`, `list_comments`, `post_check_run`, an advisory `submit_review`. Today an agent can open an MR and then goes blind — no domain events exist for MR-opened/review-submitted/check-completed (there are exactly three Kafka topics platform-wide, and none of them are these), so nothing can notify it and nothing lets it poll. This is why "the agent helps with PR verification" (item 11) is only half-built — the hard half (real isolated execution) is done; the easy-sounding half (a feedback loop) needs new domain events, which is real, if modest, work.
- Automatic triggering on MR-open/-update once those events exist, plus a declarative `.platform/verify.yaml` so "verify this MR" takes no per-caller-guessed image/command.
- `propose_file_change` currently handles one file at a time — the actual common case (5–30 files, atomically) has to go around the gateway as a plain `git push`, which means it skips provenance entirely. Extend it to a real multi-file, atomic commit.
- Requires §1's hardening as a hard precondition — don't automate triggering of a tool with today's authorization shape.

**Product framing:** this is what turns "we have an MCP server" (worth nothing in 12 months, everyone will have one) into "an agent's proposed change is verified in a real sandbox before a human ever sees it, and that result gates the merge" (worth more the longer it exists, because it can't be retrofitted onto history that predates it).

### 3.3 Bundle the schema fields that can never be added later

A distinct category, flagged sharply by the AI forecaster: fields whose cost of *not* having them from day one compounds forever, because you cannot backfill provenance for a row that was written before the column existed (`ARCHITECTURE.md` §9 says this explicitly about exactly this data). Each is a single migration, cheap in isolation, ruinous to defer:

- `model_id` on `commit_embedding` — today there isn't one, which means *swapping the embedding model is currently undocumented and unreproducible*, despite `DELIVERY_PLAN.md`'s own stated Phase 7 exit criterion requiring it. This blocks §3.7 below cleanly.
- `model_id` / `session_id` / `prompt_hash` on `agent_provenance` — named directly in `ARCHITECTURE.md` §4.13, not built.
- `author_kind` (+ `confidence`) on `decision_record` — an agent-authored decision record is indistinguishable from a human one today; this is also the cheap first step toward a real long-term bet (see §4's note on cross-session agent memory).
- Backfill `outcome`/`outcome_at` on `agent_provenance` from the merge/close/revert paths that don't write it today — only `validate_proposed_change` fills this field currently. This is also the answer to "prove we actually speed agents up": once populated, "what fraction of agent proposals merged as-is / merged with edits / were rejected / were reverted, and how long to first green check" is a real, queryable metric instead of a claim.

### 3.4 Repository lifecycle, done safely

Real product gaps, but with a trap the raw list doesn't mention: **do not build delete in the same pass as create/archive.** Forks share objects via `objects/info/alternates` pointing at their network root — deleting a fork-network root silently destroys every fork's objects. Deletion needs a `RepositoryDeleted` domain event (so the in-RAM/on-disk search index and embedding tables actually get cleaned up, since a Postgres row disappearing doesn't touch either) and a repack-or-refuse check against live forks. Create and archive are simple; ship them now. Delete is real but separate follow-on work.

A second trap, also from the architect: **branch protection is enforced only in the pre-receive git hook today.** Any new REST endpoint that mutates a ref directly (delete branch, set default branch) bypasses it silently unless the policy check is factored into one function both the hook and REST call. This has to happen *before*, not alongside, shipping branch management — otherwise the platform grows a second class of writer with different rules, exactly the kind of divergence that shows up in prod instead of in tests.

Within this bucket: branch list with ahead/behind vs. default, branch create/delete (through the shared policy function above), default-branch read *and write* (today only read exists — `GET /refs` doesn't even say which branch is default, which is the actual root cause of the "default branch doesn't stick" complaint), and a real bug found along the way: `branch_metadata.is_default` is only updated on push to that branch, so changing HEAD without a subsequent push can leave two branches simultaneously marked default in the read model.

### 3.5 Webhook UI

Backend is done (§2). This is UI work over an existing, tested REST surface: create/edit/delete, delivery log with response body/status, one-click redelivery, secret rotation. Small, self-contained, ship whenever there's a spare UI sprint.

### 3.6 Memory: measure, then fix, in that order

Per §2's corrected diagnosis: three real measurements first (baseline RSS; RSS with the embedder made lazy/conditional; RSS with tuned Kafka consumer buffers) — not because process is sacred, but because this project's own stated discipline ("never trust a green result you haven't seen red first") applies exactly as much to a memory number as to a test. Then: lazy-load the embedding model behind a config flag ("turn off the intelligence layer" is the sellable framing, not "we optimized"), tune the seven Kafka consumers off their untouched defaults, and move the tantivy index from `create_in_ram()` to the already-written, already-tested `open_or_create` — on a **node-local** path (not under the shared `repo_root`, which is exactly why RAM was chosen originally — a second node sharing that path throws `FileAlreadyExists`). This needs a real two-node test on a shared `repo_root`, or the fix is a regression wearing an optimization's clothes. Output: a published sizing formula (RAM/CPU/disk per 1,000 / 10,000 repos), which is what platform engineers actually ask for on a demo call — not a smaller number, a *predictable* one.

### 3.7 Code search over file content

Blocked by 3.6 (an in-RAM index cannot hold file-content-scale data) and improved by 3.3's `model_id` column (don't build the bigger corpus on a model you can't safely swap later). Real work once unblocked: incremental indexing off each push's own diff (not a full-tree walk), a real exclusion policy (binaries, vendored paths, size ceiling), the same ACL-filtered-retrieval pattern already used twice elsewhere in the codebase, and a cold-backfill path that doesn't block server startup the way today's commit backfill does.

### 3.8 Multilingual embedding model — decide, don't default

A real, specific bug found by the market specialist: the embedding model is `BAAI/bge-small-en-v1.5`, English-only. On a Russian-language commit corpus, semantic search returns garbage — and semantic search is precisely the feature most likely to be demoed to a prospect. Fixing this is genuinely cheap (a trait implementation swap, per §2's `Embedder` abstraction) but not free: it forces a full re-embed, and re-embedding gets more expensive the longer it's deferred, and it depends on §5.1 (which market this product is actually aimed at) because the right model differs by language mix. Decide before §3.7 expands the corpus, not after — paying for re-indexing twice is avoidable.

### 3.9 Import / migration

Missing from the original 11 items entirely, independently flagged by both the market specialist and the business analyst as the single most serious omission — "how do we move 400 repositories and ten years of history" is the first question from exactly the buyer this product needs. Re-scoped smaller than it first looks: repository-history import is close to free, because pull-mirroring already works end to end (`mirror_scheduler.rs` → `GitBackend::fetch_from_remote`, a real `git fetch --prune` with credential resolution) — "import" can be "create the repo, run one mirror pass, detach." The expensive remainder (issues/MR/comment metadata) is not required to unblock the procurement conversation and can follow later. Git LFS is a real, separate gap worth naming alongside this — zero implementation today, and its absence quietly disqualifies whole categories of repository (anything with binary assets) from being importable at all. Conditional: build this once §5.1 names a source platform to prioritize (GitHub vs. GitLab vs. Bitbucket exporters are three different jobs), ideally against a named pilot customer rather than a hypothesis.

### 3.10 Make what's already built visible

All four experts converged on the same underlying symptom by different routes: real, tested, differentiated capability (RBAC enforcement, webhook delivery guarantees, backup/restore with a chaos-tested consistency check, HA without sticky routing, the entire Agent Gateway) is invisible — not documented anywhere a buyer or even the team would see it, to the point that the raw gap list itself claimed two things were missing that were actually built and tested. For a product whose stated culture is "prove it, don't claim it," an unshown capability is commercially identical to a missing one. Two outputs, one source of truth: a capability matrix citing the actual test/demo/chaos-test that proves each claim (generated from routes and tests, not hand-maintained, or it will drift and become a fourth source of untruth within two months), and a recorded end-to-end demo of the full agent loop (scoped token → an agent finds a bug via semantic search → proposes a change on a new branch → sandbox-validates it → opens a draft MR → activity log shows it happened → the token is revoked and immediately stops working). Every step of that demo already exists in the code; assembling it costs an afternoon and is likely the highest-ROI single hour available in this whole list. **Do not publish or demo the sandbox-validation step until §1 is fixed** — showing off the exact mechanism that's currently exploitable is the wrong order.

### 3.11 Rich blob preview — images, PDF, MS Office

Added post-synthesis, direct user request (not from the original 11-item list or the panel's own pass): `RepoBrowsePage`'s blob view has a hard "binary file — no preview available" wall today (`browse.rs::get_blob`'s own doc names this as a deliberate, named-future-scope gap — `content` is only ever UTF-8 text, no base64, no raw-bytes route). That gap now needs closing for the file types buyers actually keep in a repo alongside code: images (of any raster/vector kind), PDF, and the OOXML MS Office formats. Two real pieces: (1) the raw-bytes route `browse.rs` explicitly deferred, with real extension-based `Content-Type` — the enabling primitive, useful beyond preview too (it's the missing half of a real "download this file" affordance); (2) a client-side, **extensible** viewer registry (a predicate → component lookup, not a hardcoded `if/else` chain) so a new file type is a new registry entry, not a `RepoBrowsePage` edit. Images and PDF render via the browser's own native decoders (`<img>`/`<iframe>` against a `blob:` URL) — zero new runtime weight. Word/Excel need real client libraries (`mammoth` for `.docx` → HTML, `SheetJS`/`xlsx` for `.xlsx` → a table) — both lazy-loaded, so a repo with no Office files never pays for them. **PowerPoint is a named scope cut**: no comparable lightweight browser-side `.pptx` renderer exists; ships as "no preview, download only" rather than half-built. Untrusted repo content rendered as HTML (`mammoth`'s/`SheetJS`'s output) goes into a sandboxed `iframe srcdoc`, never `dangerouslySetInnerHTML` straight into the page — the same "don't let repo content run in the app's own DOM/CSS/JS context" posture the rest of this platform already takes with agent-authored and third-party content.

---

## 4. Deliberately not building (and why)

- **Qdrant / a second vector store** — rejected unanimously; see §2. Revisit only once pgvector is measured to actually be the bottleneck, not assumed to be.
- **A first-party issue tracker** — the existing `task_reference` external-tracker integration is the right shape; competing with Jira/YouTrack head-on is a focus tax with no clear payoff. A visible, confident position ("we integrate, we don't duplicate") is cheaper and more defensible than building a third one.
- **A first-party CI engine** — `DELIVERY_PLAN.md`'s own Phase 6 gate (build only once a concrete trigger exists) is the right call; the Jenkins/ArgoCD integration already covers the real need.
- **A package/OCI registry** — Gitea has one; it isn't cited as a reason anyone chose Gitea. Second-quarter material at the earliest.
- **Warm build caches / pooled sandbox workers for verification** — real eventually, premature now; there's no agent traffic volume yet to justify the operational cost of a persistent pool. Revisit once §3.2 actually generates load.
- **A general-purpose long-lived agent memory subsystem ("repo_knowledge")** — the AI forecaster's own strongest long-horizon idea (and a genuinely interesting one: this project has already hand-built a prototype of exactly this, in `self-ident.md` and the `tasks/phase-N-context.md` files, and a real version could auto-invalidate itself when the code it references changes — something no external RAG tool can do, since it never sees a push event). Correctly re-scoped in Round 2 from "build this" to "buy the option": §3.3's `author_kind`/`confidence` on decision records is the cheap first step; the real subsystem (SCIP-symbol-linked memory with automatic invalidation) is a distinct, larger bet for whenever code intelligence stops being Rust-only.
- **Geo-replication, a WASM plugin marketplace** — both require an installed base this product doesn't have yet; building either now is designing for a customer that doesn't exist.

---

## 5. Decisions that block parts of §3 — need a product-owner call

### 5.1 RU/CIS beachhead vs. global market

The evidence is genuinely mixed and no expert found grounds to resolve it alone: this repo's own `origin` points at `gitverse.ru`, the raw task notes are in Russian, and the competitor list explicitly names GitVerse alongside GitHub/Gitea/Bitbucket — but the product itself has zero localization (English-only UI, English-only docs), zero mention anywhere in the codebase of FSTEC/152-FZ/the Russian software registry/Astra Linux/RED OS/GOST cryptography, an English-only embedding model, and its own architecture doc names Claude models (not available directly in a Russian-market deployment) as the target inference provider. **The panel's read: this is a globally-built product made by a Russian-speaking developer who happens to host on GitVerse, not evidence of a chosen market.** The recommendation, offered but not decidable by the panel itself: treat RU/CIS as a beachhead (a real regulatory-mandate market with fewer competitors and a live Bitbucket-Data-Center-EOL displacement wave to catch) rather than the only market, since model-sovereignty (§4's traits-based `Embedder`/`InferenceProvider`) means the same codebase serves both — the beachhead choice adds a bounded localization/compliance track, it doesn't fork the product.

This decision has real downstream cost if delayed: it determines §3.8's model choice, §3.9's first import-source priority, and whether a localization/compliance track enters the roadmap at all. Needs a date attached, even if the answer isn't ready yet — the cost of the embedding-model decision specifically grows with every commit indexed under the wrong one.

### 5.2 Monetization model

Not addressed by the original task, but raised independently and left unresolved: a plausible open-core hypothesis — core git hosting open (to compete with Gitea on installs), with Agent Gateway governance/audit, cluster/HA, and backup/DR as a paid enterprise tier (the two areas the panel found the product is already ahead on and doesn't know it). One explicit caution from the panel: don't gate the Agent Gateway itself behind the paid tier — it's the growth engine and the differentiator; gate the *governance and audit surface over it* instead (which is also exactly where the CISO budget the market analysis identifies actually lives).

### 5.3 Does an agent's review count toward required approvals?

A concrete policy question with a real schema consequence, surfaced by the AI forecaster: should `mr_review` need an `author_kind` split, and `required_approvals` split into `required_approvals` / `required_human_approvals`, so an agent's advisory review is visible but never silently satisfies a human-approval gate? Panel's default answer is "never, by default, configurable" — a real 24-month-horizon question (§3's provenance work above is the low-cost way to keep this option open without committing to an answer now).

---

## 6. Item-by-item verdict (reference)

| # | Raw item | Verdict |
|---|---|---|
| 1 | Memory ~1GB, will it grow forever | Misdiagnosed (§2) — real fix is §3.6, sequenced after the trust/access epic |
| 2 | No code search, only commits | Real; blocked by §3.6, delivered as §3.7 |
| 3 | Add Qdrant for agent embeddings | Rejected (§2, §4) — real gap is corpus coverage, addressed inside §3.7 |
| 4 | No branch management | Real; §3.4, gated on the shared branch-protection-policy precondition |
| 5 | No default-branch selection | Real, and partly a read-model bug (§3.4) |
| 6 | No repo create/delete/archive | Real; create+archive are simple (§3.4), delete is real but separately scoped (fork-alternates risk) |
| 7 | Access control is "fictional" | Misdiagnosed (§2) — RBAC is real; the three actual gaps are §3.1 |
| 8 | No public/private repos | Real; folded into §3.1 as one enforcer-level decision, not per-handler |
| 9 | No webhook management | Half wrong (§2) — backend done, UI-only gap, §3.5 |
| 10 | Pareto analysis vs. Gitea/GitHub/Bitbucket/GitVerse | Answered across §3 and §5.1 — table stakes (§3.1, §3.4, §3.9) unblock the demo; the real differentiator (§3.2, §3.3) is what's worth leading with once table stakes are covered |
| 11 | How agents are helped; built-in PR verification | Half-built, hard half done (§2, §3.2) — the isolated-execution mechanism is real; what's missing is the feedback wiring, not a rebuild |
