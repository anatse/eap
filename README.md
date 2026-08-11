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
| [`self-ident.md`](self-ident.md) | **Read this first, every session.** Role, session bootstrap order, model-selection guide. |
| [`IMPLEMENTATION_PRINCIPLES.md`](IMPLEMENTATION_PRINCIPLES.md) | The working rulebook: target stack from day 0, vertical slices, light DoD, how tasks/context are tracked. |
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | The target architecture — the compass. C4 levels, component design, technology choices, decision records (e.g. the git-engine two-layer split in §6). |
| [`DELIVERY_PLAN.md`](DELIVERY_PLAN.md) | The phase map (0 through 7) at a high level. |
| [`tasks/`](tasks/) | Where the real work is tracked: one `phase-<n>-<name>.md` (task table) + `phase-<n>-context.md` (append-only decisions/gotchas log) per phase, detailed just before that phase starts. |

## Current status

**Phase 0 (the walking spine) is done.** A real Rust server serves
`git clone`/`git push` over Smart HTTP, gated by real Keycloak JWT auth,
with a repo-creation API backed by Postgres, push events published to
Redpanda, and a `gix` feasibility spike on file. See
[`tasks/phase-0-spike.md`](tasks/phase-0-spike.md) and
[`tasks/phase-0-context.md`](tasks/phase-0-context.md) for the full
task-by-task record, including the real bugs found and fixed along the way.

Phase 1 hasn't been decomposed yet — phases are detailed one at a time,
just before entering them (not planned far in advance, since later phases
will be shaped by what earlier ones actually teach).

## Running the dev stack

Real infrastructure from day 0 — Postgres, Redpanda (Kafka protocol),
Keycloak, MinIO, Vault (dev-mode KMS) — via Docker or Podman compose:

```bash
docker compose up -d                    # or: podman compose up -d
docker compose ps                       # wait for all five to report healthy
./scripts/migrate.sh                    # applies db/changelogs/ via Liquibase
./scripts/init-minio-bucket.sh          # P1-9: bucket the BlobStore contract tests need
./scripts/setup-shared-fs-mount.sh      # P1-10: real network-transported FS the RepositoryStorage/multi-node tests need
./scripts/init-vault-transit.sh         # P1-11: Transit engine + KEK the SecretStore contract tests need
cargo test --workspace                  # drives the real git/curl/Kafka clients
cargo run --bin server                  # starts the server (default: 0.0.0.0:8080)
```

The last three setup scripts are required, not optional — the P1-9/P1-10/P1-11 tests they provision for deliberately `assert!` rather than silently skip when the resource is missing (a silently-skipped test would be a green suite that proved nothing), so `cargo test --workspace` hard-fails without them. `./scripts/setup-shared-fs-mount.sh --stop` tears the mount down.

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
