--liquibase formatted sql

-- NF-11 (`tasks/new_features_plan.md` §3.1): backfills every pre-existing
-- org-less repository (`repository.org_id IS NULL`) into a single new
-- root org, slug `unclaimed`. Product-owner decision (asked and answered
-- explicitly for this task, not assumed): a single `unclaimed` org a
-- platform admin re-binds by hand, **not** an attempt to reconstruct each
-- repository's real owner from `audit_event`/`agent_provenance` — that
-- alternative was considered and explicitly declined.
--
-- **Real blast radius, measured against the live dogfood/dev-stack
-- `platform` database before writing this migration** (not guessed):
-- 342 of 433 repository rows had `org_id IS NULL` at the time this
-- migration was authored. `apps/xtask`'s new `nf11-backfill-report`
-- subcommand was run against that same database first, read-only, to
-- confirm this number before anything was applied for real.
--
-- **The org is created with zero `org_role_binding` rows, deliberately.**
-- `apps/server/src/orgs.rs`'s real `POST /orgs` root-org path always
-- grants its creator `Owner` immediately after — the "bootstrap grant"
-- without which a fresh root org is unusable by anyone. This migration
-- has no creator/subject to grant that to (it runs as a schema migration,
-- not as an authenticated caller), so inventing one (e.g. a magic
-- "platform-admin" subject) would be a silent, undocumented policy
-- decision nobody asked for. An org with zero bindings is a real,
-- already-supported shape — every consumer of `org_role_binding` is a
-- plain join/select, not a query that assumes at least one row exists
-- (see `crates/metadata/src/lib.rs`'s `list_permissions`, and its own
-- test `list_permissions_on_an_org_less_repository_is_empty_not_an_error`
-- for the identical "empty is fine" precedent) — it is simply unusable
-- through the API until a platform operator binds themselves `Owner`
-- directly against Postgres, exactly as this row's own DoD text says.
--
-- **Idempotent by construction**, on top of Liquibase's own
-- run-once-per-changeset tracking: `organization_root_slug_key` (a real
-- unique index on `slug` where `parent_id IS NULL`, `0007-organization.sql`)
-- would reject a second literal INSERT outright, so this is defense in
-- depth, not the only thing preventing a duplicate `unclaimed` org.

--changeset ai-author:0034-unclaimed-org-repo-backfill-create-org
-- `path` is intentionally not set here -- `organization_set_path_trigger`
-- (`0007-organization.sql`) computes it from `slug`/`parent_id` on every
-- INSERT, the same way `metadata::PostgresOrganizationRepository::create_organization`'s
-- own INSERT (which also never sets `path`) relies on it.
INSERT INTO organization (id, parent_id, name, slug)
SELECT gen_random_uuid(), NULL, 'Unclaimed', 'unclaimed'
WHERE NOT EXISTS (SELECT 1 FROM organization WHERE slug = 'unclaimed' AND parent_id IS NULL);

--rollback DELETE FROM organization WHERE slug = 'unclaimed' AND parent_id IS NULL;

--changeset ai-author:0034-unclaimed-org-repo-backfill-assign-repos
UPDATE repository
SET org_id = (SELECT id FROM organization WHERE slug = 'unclaimed' AND parent_id IS NULL)
WHERE org_id IS NULL;

--rollback UPDATE repository SET org_id = NULL WHERE org_id = (SELECT id FROM organization WHERE slug = 'unclaimed' AND parent_id IS NULL);
