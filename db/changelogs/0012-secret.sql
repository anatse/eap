--liquibase formatted sql

-- Phase 1 (P1-11, `P1-T6`): `SECRET` for `SecretStore`'s KMS-envelope
-- implementation (`ARCHITECTURE.md` §4.10). Only ever holds the envelope
-- output -- `ciphertext` (the secret's plaintext, AES-256-GCM-encrypted
-- under a per-secret data-encryption-key), `nonce` (that encryption's
-- 96-bit GCM nonce), and `wrapped_dek` (the DEK itself, wrapped by the dev
-- KMS's Transit `encrypt` operation -- an opaque `vault:v1:...` blob this
-- table's own reader cannot unwrap without a live call to the KMS, which
-- holds the key-encryption-key and never persists it here). No plaintext,
-- no raw DEK, ever.
--
-- **`secrets` owns this table directly** (raw sqlx in `crates/secrets`,
-- same as `auth` already does for `personal_access_token`), not through
-- `metadata`. Settles the open question the 2026-07-29 cross-architecture
-- review's Finding 9 deliberately left for whoever picked up P1-11 (see
-- `tasks/phase-1-context.md`): a trait crate may own tables that are
-- private to its own domain and never queried generically by another
-- crate's trait -- `metadata` stays the single source of truth for
-- entities other crates need to look up (repo, org, ref), not for every
-- table in the schema. The `xtask lint-deps` rule (`secrets`'s only
-- workspace edge may be `common`) already assumed this shape; this
-- migration is what makes it real.
--
-- `org_id`/`repo_id` are nullable FKs matching the ER diagram's
-- `ORGANIZATION ||--o{ SECRET`/`REPOSITORY ||--o{ SECRET` relationships,
-- `ON DELETE SET NULL` like `repository.fork_parent_id` (a deleted owner
-- should orphan the pointer, not cascade-delete a credential that may
-- still be in use elsewhere). Schema-only, matching P1-8's fork-lineage
-- precedent: no caller sets either column yet -- `SecretStore::put_secret`
-- takes no scope parameter, since no consumer exists yet (P1-14's webhook
-- HMAC secrets, or Phase 6 CI credentials, are the first likely callers).
-- `id` is the whole identity `SecretStore` exposes (`SecretId`) -- there
-- is no other natural key to be unique on.

--changeset ai-author:0012-secret-table
CREATE TABLE secret (
    id UUID PRIMARY KEY,
    org_id UUID NULL REFERENCES organization(id) ON DELETE SET NULL,
    repo_id UUID NULL REFERENCES repository(id) ON DELETE SET NULL,
    ciphertext BYTEA NOT NULL,
    nonce BYTEA NOT NULL,
    wrapped_dek TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

--rollback DROP TABLE secret;
