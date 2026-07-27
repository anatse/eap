# Phase 0 — Context & Decisions Log

**Append-only.** The AI author writes here as work proceeds — decisions made, things tried and rejected, gotchas discovered, and anything the next (cold-start) session must not re-derive. Newest at the bottom; date every entry.

Task table lives in [`phase-0-spike.md`](./phase-0-spike.md). See `IMPLEMENTATION_PRINCIPLES.md` §5 for how this file is maintained.

---

## Entries

- **2026-07-26 — P0-0 started (status: DOING), then handed off Opus→Sonnet mid-task.**
  - **Environment facts (verified):** `cargo` 1.97.1 / `rustc` 1.97.1 present. **`docker` is NOT installed in the AI sandbox** → the AI authors `docker-compose.yml`, but the *"all healthy"* verification must be run by the **user** (`docker compose up -d`), who has Docker. Git is on branch **`master`** (only "Initial commit") → **branch before committing** (e.g. a `phase-0` branch).
  - **Done so far:** root `Cargo.toml` created — workspace, `resolver = "2"`, members `apps/server` + `crates/common`, `[workspace.package]` edition 2021 / version 0.0.0 / rust-version 1.97, `[workspace.dependencies] common = { path = "crates/common" }`.
  - **⚠ Immediate next step:** the workspace members **do not exist yet**, so `cargo build` will currently fail. Create them next:
    - `crates/common/` — minimal lib (e.g. `pub fn platform_name() -> &'static str`).
    - `apps/server/` — minimal bin depending on `common` (plain `fn main()` printing a banner; **tokio/axum come in P0-1, not here**).
    - `.gitignore` (`/target`, `.env`).
    - `docker-compose.yml` — postgres 17, redpanda, keycloak 26 (`start-dev`), minio, each with a healthcheck + named volumes.
  - **Then:** run `cargo build` (offline-clean — no crates.io deps yet) to hit the "green" part of DoD; ask the user to run `docker compose up -d` for the "healthy" part; then commit on a `phase-0` branch and set P0-0 → DONE.
  - **Known risk to flag on first real run:** compose **healthchecks are unverified by the AI** (no Docker locally). Keycloak (management port 9000, `KC_HEALTH_ENABLED`) and MinIO images are minimal and may lack `curl`/`bash` — expect the healthcheck `test:` commands to need a first-run tweak. Not a blocker, just don't trust them until `docker compose ps` shows healthy.

- **2026-07-26 — P0-0 continued (Sonnet 5 session), status: DOING → TESTING.**
  - **Created:** `crates/common/` (lib, `platform_name()` + one unit test), `apps/server/` (plain `fn main()` banner, deliberately no tokio/axum — that's P0-1), `.gitignore` (`/target`, `.env*`, key/pem files; `Cargo.lock` is *not* ignored — this is a binary workspace, so the lockfile should be committed for reproducible builds), `docker-compose.yml` (postgres:17, redpanda `redpandadata/redpanda:latest`, keycloak:26.0 `start-dev`, minio:latest), all with healthchecks and named volumes.
  - **Bug caught and fixed before it ever ran:** initial compose draft mapped both Keycloak's management port and MinIO's S3 API port to host `9000` — a real collision. Fixed by remapping Keycloak's management port to host `9010` (container-side still 9000, so its own healthcheck target is unaffected). Worth a general lesson: **re-read the full port list for collisions every time a new service is added to compose**, don't just check the new service in isolation.
  - **Verified myself (no Docker available in this sandbox):**
    - `cargo build --workspace` → green.
    - `cargo run --bin server` → prints the expected banner.
    - `cargo test --workspace` → 1 test passes (`common::tests::platform_name_is_stable`).
    - `Cargo.lock` generated (227 bytes, 2 workspace members, no external deps yet — expected, we haven't added tokio/axum/etc. yet).
  - **NOT verified (needs the user, who has Docker):** `docker compose up -d` then `docker compose ps` — need to confirm all four services report healthy. **The Keycloak healthcheck (bash `/dev/tcp` trick) is the one most likely to need a fix** — flagged in the compose file's own comments. If it fails, `docker compose logs keycloak` first.
  - **Git state:** created branch `phase-0` off `master` (was on `master` with only "Initial commit"). **Not committed yet** — per the DoD, P0-0 isn't done until Docker health is confirmed by the user. Pre-existing unrelated uncommitted changes on `master` (`README.md` has stray pasted chat text, `.claude/settings.local.json` has minor permission additions) were left untouched — not in scope for this task, flagged to the user separately rather than silently folded into this commit.
  - **Next action:** ask the user to run `docker compose up -d && docker compose ps`, report the output. On confirmed healthy → `git add` the P0-0 files specifically (not `-A`, to avoid sweeping in the unrelated README/.claude changes) → commit → set P0-0 to `DONE` → move to P0-1.

- **2026-07-26 — Environment correction: dev machine has Podman, not Docker.**
  - Confirmed: `podman 5.8.4`, with `podman compose` delegating to `podman-compose 1.6.0` (a recent-enough version with real healthcheck support). Command shape is identical to Docker: `podman compose up -d`, `podman compose ps`, `podman compose logs <service>`.
  - **No architecture impact** — Podman is OCI/compose-spec compatible; this is a local-tooling fact, not a stack decision. Slight positive: Podman's `podman play kube` leans toward the Kubernetes target this whole platform is built for anyway.
  - Corrected wording in `docker-compose.yml`'s header comment and `IMPLEMENTATION_PRINCIPLES.md` §1 from Docker-specific to engine-agnostic phrasing, since both previously said "docker compose" as if that were the only option — a small factual correction, not a design change (§6: keep the compass current applies to environment facts too, not just architecture).
  - **Still pending:** the user running `podman compose up -d` + `podman compose ps` and reporting whether all four services come up healthy. Named volumes are used everywhere (no bind mounts), which should sidestep the SELinux-labeling issues Podman bind-mounts often need (`:Z`/`:z`) — worth remembering if a *bind mount* is ever introduced later on a machine with SELinux enforcing (this dev machine is Fedora).

- **2026-07-27 — First `podman compose up -d` attempt: 2 of 4 images failed to pull.**
  - **Root cause (confirmed, not a guess):** `postgres:17` and `redpandadata/redpanda:latest` are *unqualified* image references (no registry host). On this Fedora machine, Podman's configured unqualified-search-registries tries `registry.fedoraproject.org` — which doesn't mirror Docker Hub — and errors with "manifest unknown" instead of falling through to `docker.io`. `quay.io/keycloak/keycloak:26.0` worked because it was already fully qualified; `minio/minio:latest` happened to resolve through to `docker.io` successfully (inconsistent — don't rely on that).
  - **Fix applied (general, not Podman-specific):** fully qualified every image reference with its registry host (`docker.io/library/postgres:17`, `docker.io/redpandadata/redpanda:v26.1.2`, `docker.io/minio/minio:latest`; Keycloak unchanged, already qualified). This removes the ambiguity regardless of which machine/engine runs the compose file — a real portability fix, not a workaround for this one machine.
  - **Also pinned Redpanda to an explicit version** (`v26.1.2`, confirmed current via a Docker Hub lookup — the `latest` tag does point to it) instead of floating `latest`, for reproducibility. `latest`/`postgres:17` themselves were never the problem; registry resolution was.
  - **Lesson for future compose edits:** always fully-qualify image references from the start — don't rely on the host's default registry search order, since it's genuinely different across distros (this bit us on Fedora specifically) and across Docker vs. Podman defaults.
  - Two containers (`keycloak`, `minio`) were created and left in "Up ... (starting)" state from the failed attempt. Asked the user to `podman compose down` first, then retry `up -d` clean, rather than layering a second `up` on top of a partial one.
  - **Still pending:** user re-running the retry commands below and reporting `podman compose ps` output.

- **2026-07-27 — P0-0 DONE.** User authorized the AI to run the retry commands directly (turns out `podman` — unlike `docker` — *is* available in this Bash environment; only checked/found missing earlier for `docker` specifically). Ran `podman compose down` (clean slate) → `podman compose up -d` → `podman compose ps`: **all four services (postgres, redpanda, keycloak, minio) reported `healthy`** on the first try post-fix, including the two healthchecks flagged as unverified (Keycloak's `/dev/tcp` trick, MinIO's curl check) — both worked without further changes.
  - Committed on branch `phase-0` (commit `786d12b`), staging only the P0-0-relevant paths (`.gitignore`, `Cargo.toml`/`Cargo.lock`, `apps/`, `crates/`, `docker-compose.yml`, `IMPLEMENTATION_PRINCIPLES.md`, both phase-0 task files) — deliberately excluded the pre-existing unrelated `README.md`/`.claude/settings.local.json` changes, which are still sitting uncommitted on this branch, unresolved (see the open question below).
  - **The dev stack is left running** (`podman compose down` was NOT run after verifying) — P0-1 onward can assume Postgres/Redpanda/Keycloak/MinIO are up unless something has restarted the machine.
  - **Environment correction for future sessions:** `podman` (and `podman-compose`) ARE available to the AI's own Bash tool on this machine — only `docker` itself is absent. Don't assume "no container engine available to the AI" going forward; re-verify with `which podman` if in doubt.
  - **Next:** P0-1 — minimal axum server (`/healthz`, figment config, tracing). Now started (status: DOING).

- **2026-07-27 — P0-1 implemented and verified end-to-end (status: TESTED).**
  - **Structure choice:** `build_app() -> Router` kept separate from binding/serving in `main()`, specifically so tests exercise the route table via `tower::ServiceExt::oneshot` without opening a real socket. Cheap to do now; worth keeping as the pattern once more routes (git Smart HTTP in P0-2/P0-3) land — avoids port-conflict flakiness in tests.
  - **`config.rs`:** `AppConfig` via `figment`, env-prefixed `APP_` (e.g. `APP_BIND_ADDR`), defaults to `0.0.0.0:8080`. Two tests: one checks the `Default` impl directly (deliberately doesn't touch process env — mutating env vars is racy across parallel tests); the other uses `figment::Jail` (needs the `test` feature) for an isolated env-var sandbox to verify override behavior safely.
  - **Dependency gotchas hit and fixed (worth remembering):**
    - `tracing_subscriber::fmt().json()` needs the `json` feature explicitly — not in the default feature set. Build failed with "method not found" until added.
    - `figment::Jail` needs `features = ["test"]`, and only made sense as a **dev-dependency** (test-only). `cargo add figment --dev --features test` correctly produced a *second* `figment` entry under `[dev-dependencies]` alongside the existing regular `env`-featured one — Cargo unions features across dependency kinds when building test targets, so this is correct, not a duplicate-dependency mistake, despite looking odd in the manifest.
    - `tower::ServiceExt` (for `.oneshot()` in tests) needed `tower` added directly as a dev-dependency with the `util` feature — it's pulled transitively via axum, but transitive presence doesn't put its traits in scope for our own test code.
  - **Verified live, not just via `cargo test`:** ran the binary with `APP_BIND_ADDR=127.0.0.1:18080 cargo run`, `curl`'d `/healthz` → `200 ok`, confirmed log lines are real JSON objects (`{"timestamp":...,"level":"INFO","fields":{"message":...},"target":"server"}`), and confirmed the env override actually took effect (bound to `18080`, not the `8080` default) — then killed the background process. `cargo test --workspace`: 4/4 passing (1 in `common`, 3 in `server`).
  - **Not yet committed** — will commit once this entry is written, moving P0-1 to `DONE`.

- **2026-07-27 — P0-2 implemented and verified end-to-end (status: TESTED). This is the load-bearing task of Phase 0 — the spine actually works.**
  - **Design: a faithful CGI bridge, nothing protocol-aware in our own code.** `git_http::handler` shells out to `git http-backend` as a subprocess per request (per `ARCHITECTURE.md` §6 — git binary is the primary *transport* engine at launch), translating HTTP ⇄ CGI: request method/path/query/content-type → env vars (`GIT_PROJECT_ROOT`, `GIT_HTTP_EXPORT_ALL=1`, `PATH_INFO`, `REQUEST_METHOD`, `QUERY_STRING`, `CONTENT_TYPE`, `CONTENT_LENGTH`), request body → subprocess stdin (closed after writing, so http-backend sees EOF), subprocess stdout → parsed as a CGI response (`Status:` header line → HTTP status, blank line separates headers from body) and translated into an axum `Response`. Our code never touches the git protocol itself — matches the architecture's "leaf, not a hub" principle even at this raw-subprocess level.
  - **`GIT_HTTP_EXPORT_ALL=1`** is set unconditionally rather than requiring a `git-daemon-export-ok` file per repo — deliberate: repo-level access control is a Phase 1 concern owned by our own auth layer (`ARCHITECTURE.md` §3.3), not git's built-in export mechanism. The path-traversal check (`path.contains("..")`) in the handler is sanity, not the real auth boundary.
  - **Axum 0.8 routing syntax note:** wildcard capture is `/{*path}`, not the old `/*path` — 0.8 changed path-parameter syntax to `{param}`/`{*rest}`. The static `/healthz` route and the `/{*path}` catch-all coexist fine; axum's matcher (matchit) prioritizes static segments over wildcards, confirmed by the passing `/healthz` test with the catch-all also registered.
  - **`build_app()` signature changed** (now takes `repo_root: PathBuf`) — updated the existing `healthz` test accordingly (now uses a `tempfile::tempdir()`).
  - **The real proof-point test:** `git_clone_over_smart_http_succeeds` — seeds a bare repo fixture via git's *local* transport (`git init --bare`, then a separate work-dir commit pushed in via local path, deliberately independent of the HTTP code under test — a clean fixture, not circular), binds our real server to an OS-assigned ephemeral port (`127.0.0.1:0`), then drives the **actual `git` CLI as a subprocess** (`git clone http://<addr>/testrepo.git`) and asserts both success *and* correct file content — not just exit-code success, which could hide an empty/broken clone. **Passed on the first run.**
  - **Bug caught while writing the fixture, before it ever ran:** initial draft passed `bare_repo_path` (the not-yet-existing target dir) as the `cwd` for `git init --bare`, which is backwards — `git init --bare <name>` needs to run *from the parent* with the repo name as an argument, since the target directory doesn't exist yet to `cd` into. Fixed before running.
  - **Verified twice:** the automated integration test above, **and** a separate fully manual end-to-end pass — real fixture built by hand, real `cargo run` binary (not the test harness) bound to a real port, real `git clone` from the shell, content checked, **and `git fsck --full` on the clone confirmed clean** (empty output). Manual scratch dir cleaned up afterward.
  - **Known scope limits, deliberately deferred, not overlooked:**
    - Response body is fully buffered in memory (`output.stdout`, `Bytes` request body) rather than streamed — fine at spike scale; large-object streaming is a real concern for later phases, not Phase 0.
    - No repo-existence/creation API yet — the bare repo has to already exist on disk. That's P0-4 (repo-creation API + Postgres row).
    - `git-receive-pack` (push) is not yet enabled/tested — that's P0-3, next.
  - **Committed?** Not yet as of this entry — will commit immediately after writing this, moving P0-2 to `DONE`.

## Open questions / to-resolve

- **`README.md` has stray pasted chat text** (from a session prior to Phase 0 work), and `.claude/settings.local.json` has a small, unrelated permissions diff — both still sitting uncommitted on `phase-0`, deliberately excluded from the P0-0 commit. Neither blocks anything; ask the user whether to clean up `README.md` (probably wants real project-intro content, or to just reset it empty) and whether the settings diff should be committed or dropped.

## P0-7 gitoxide feasibility note

- _(filled in when P0-7 runs — what gix did cleanly, where it fell short vs. `git`, and the seed recommendation for the §6 decision gate)_
