--liquibase formatted sql

-- Phase FIX (PFIX-1, fixes Finding 2): `repository.id` (already a UUID)
-- becomes the one and only repository identity — `RepoId` in Rust now
-- literally wraps this column instead of being a second, competing
-- slug-based identity. `slug` is renamed `path` (still the human-facing
-- address; PFIX-1 keeps single-segment paths valid so existing rows don't
-- need rewriting) and gains an `org_id`, nullable until P1-4 adds the
-- `organization` table. Uniqueness moves off a single global `UNIQUE(slug)`
-- to `(org_id, path)` — but until org_id is populated, every repo is still
-- in one global, unscoped path space (a NULL-org partial unique index),
-- so today's behavior is unchanged; per-org uniqueness only takes effect
-- once P1-4 starts writing org_id. See tasks/phase-fix-context.md, Finding 2.

--changeset ai-author:0002-repoid-uuid-and-org-scoping
ALTER TABLE repository RENAME COLUMN slug TO path;
ALTER TABLE repository DROP CONSTRAINT repository_slug_key;
ALTER TABLE repository ADD COLUMN org_id UUID NULL;

-- Scoped uniqueness for repos that do belong to an org (P1-4 onward).
CREATE UNIQUE INDEX repository_org_id_path_key ON repository (org_id, path) WHERE org_id IS NOT NULL;
-- Global uniqueness preserved for today's org-less repos (org_id IS NULL) —
-- matches the pre-PFIX-1 behavior exactly until orgs exist.
CREATE UNIQUE INDEX repository_path_key_when_no_org ON repository (path) WHERE org_id IS NULL;

--rollback DROP INDEX repository_path_key_when_no_org;
--rollback DROP INDEX repository_org_id_path_key;
--rollback ALTER TABLE repository DROP COLUMN org_id;
--rollback ALTER TABLE repository ADD CONSTRAINT repository_slug_key UNIQUE (path);
--rollback ALTER TABLE repository RENAME COLUMN path TO slug;
