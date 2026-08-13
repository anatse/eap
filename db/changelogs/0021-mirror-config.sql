--liquibase formatted sql

-- Phase 3 (P3-7, P3-T7): the Mirror Service's own metadata table,
-- ARCHITECTURE.md §4.7's exact schema:
-- "MIRROR_CONFIG(repo_id, direction[push|pull], remote_url,
-- credentials_secret_id, schedule, last_sync_status)". A repository can
-- have more than one mirror config (REPOSITORY ||--o{ MIRROR_CONFIG :
-- has -- e.g. pull from one upstream and push to another remote at
-- once), so this is its own table keyed on a fresh `id`, not a handful
-- of nullable columns bolted onto `repository`.
--
-- This phase implements the `pull` direction only (P3-7's own DoD: "a
-- new service: pull-mirror scheduling..."); `push` is a real, distinct
-- future feature (ARCHITECTURE.md §4.7: push-mirrors react to
-- `RepositoryUpdated` directly, no polling needed -- a different
-- trigger shape, not just the same scheduler pointed the other way).
-- The `direction` column exists now so a `push` row is representable
-- without a later migration, even though nothing reads/writes one yet.
--
-- `credentials_secret_id` has no FK to a SecretStore table -- there
-- isn't one; it's the opaque `SecretId` handle `crates/secrets`'s own
-- `SecretStore` trait already anticipated exactly this column for (see
-- that trait's own `put_secret` doc: "e.g. a MIRROR_CONFIG.credentials_secret_id").
-- NULL means an anonymous remote (no auth needed) -- the demo/test
-- default, since a local reference remote needs none.
--
-- `schedule` from the ARCHITECTURE.md sketch is deliberately NOT a
-- column here: this phase's scheduler is a flat periodic sweep (same
-- "intentionally simple for this phase" scope limit `apps/server::gc`'s
-- own module doc already took), not `tokio-cron-scheduler`'s per-job
-- cron expressions -- see `tasks/phase-3-context.md`'s P3-7 entry for
-- why. Adding a real `schedule` column without anything reading it
-- would be exactly the kind of unused, speculative column this
-- project's own discipline avoids; add it when a per-mirror schedule is
-- actually built.

--changeset ai-author:0021-mirror-config
CREATE TABLE mirror_config (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository (id),
    direction TEXT NOT NULL CHECK (direction IN ('push', 'pull')),
    remote_url TEXT NOT NULL,
    credentials_secret_id UUID NULL,
    last_sync_status TEXT NULL,
    last_synced_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The scheduler's own discovery query (list every repo's mirrors) and
-- the admin API's "list this repo's mirrors" both key on repo_id.
CREATE INDEX mirror_config_repo_id_idx ON mirror_config (repo_id);

--rollback DROP TABLE mirror_config;
