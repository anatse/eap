--liquibase formatted sql

-- Phase 1 (P1-3, P1-T2): personal access tokens for git-over-HTTPS clients
-- that can't do a browser OIDC redirect (ARCHITECTURE.md §3.3's "one claims
-- format, three ways to get there" — this is the second way, after Keycloak).
--
-- `token_hash` is an argon2 hash and nothing else is stored that could
-- reconstruct the secret (DoD: "PATs are never stored except as an argon2
-- hash"). Lookup doesn't need a second fast-hash column: the presented
-- token embeds its own row id (`pat_<id>_<secret>`), so verification is an
-- O(1) lookup by `id` followed by a single argon2 comparison against that
-- one row -- no need to hash-and-scan.
--
-- No FK to a USER table: none exists yet (P1-4+ is the org/user work).
-- `subject` carries whatever identity string owns this token -- today
-- that's a Keycloak `sub` (the caller must already hold a valid Keycloak
-- JWT to mint one, see apps/server/src/pats.rs), matching the same
-- identity anchor Claims::subject uses everywhere else.

--changeset ai-author:0006-personal-access-token
CREATE TABLE personal_access_token (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    subject TEXT NOT NULL,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NULL,
    revoked_at TIMESTAMPTZ NULL
);

-- "List my tokens" is the obvious next query once there's any UI for this;
-- cheap to add now, costs nothing unused.
CREATE INDEX personal_access_token_subject_idx ON personal_access_token (subject);

--rollback DROP TABLE personal_access_token;
