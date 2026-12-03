--liquibase formatted sql

-- NF-15 (`tasks/new_features_plan.md` §3.4): closes the real
-- "two-simultaneous-defaults" gap the indexer's own module doc already
-- named -- a push writing `is_default = true` for its own ref never
-- cleared a stale `true` a prior push had left on a *different* ref of
-- the same repo, once HEAD moved between them (`main` pushed while HEAD
-- pointed at it, then HEAD moved to `other`, then `other` pushed --
-- `main`'s row was never revisited, so both ended up `true`).
-- `CommitIndexRepository::upsert_branch_metadata` now clears any other
-- true row in the same transaction as the upsert; this partial unique
-- index is the hard DB-level backstop for that invariant regardless of
-- which code path ever writes this table.

--changeset ai-author:0036-branch-metadata-single-default
CREATE UNIQUE INDEX branch_metadata_one_default_per_repo ON branch_metadata (repo_id) WHERE is_default;

--rollback DROP INDEX branch_metadata_one_default_per_repo;
