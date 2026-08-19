--liquibase formatted sql

-- NF-9/NF-9b (`tasks/new_features_plan.md`, §3.1/§3.4): `repository` has
-- never carried a visibility or archive concept -- every org-scoped repo
-- is governed strictly by its `ORG_ROLE_BINDING`s (the `private` default
-- below preserves that behaviour exactly) and there was no way to retire
-- a repository without deleting it outright.
--
-- Deliberately a two-value `visibility` enum, not three: `public` is NOT
-- added here -- see NF-36 (anonymous read). A `public` value would be
-- indistinguishable from `internal` until an anonymous-read path exists
-- to actually differentiate them, and a value an admin can set but that
-- does nothing yet is worse than not offering it: they would set it and
-- believe it took effect.

--changeset ai-author:0033-repository-visibility-and-archived-at
ALTER TABLE repository ADD COLUMN visibility TEXT NOT NULL DEFAULT 'private'
  CHECK (visibility IN ('private', 'internal'));
ALTER TABLE repository ADD COLUMN archived_at TIMESTAMPTZ;

--rollback ALTER TABLE repository DROP COLUMN archived_at;
--rollback ALTER TABLE repository DROP COLUMN visibility;
