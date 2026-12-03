--liquibase formatted sql

-- Phase 8, 8d-4e (plan §10.8/`S-20`: coalesce a burst of pushes into one
-- conformance run). Owned directly by `apps/server` (raw SQL, no crate
-- wraps it), the same "no repository trait, just a handful of plain
-- queries" shape `job_lease`/`lease.rs` already established for a table
-- that exists purely to coordinate background triggers, not to persist
-- real domain data.
--
-- One row per `(repo_id, branch)` that has a pending, not-yet-checked
-- push -- upserted on every real push (replacing `sha`/`marked_at`, never
-- accumulating a row per push), and claimed by the debounce flush via a
-- `DELETE ... WHERE marked_at = $3 RETURNING sha`, so a fresh mark that
-- lands *while* a flush is already in flight for the old value survives
-- untouched (the delete simply matches zero rows) rather than being lost.

--changeset ai-author:0052-architecture-conformance-dirty
CREATE TABLE architecture_conformance_dirty (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    branch TEXT NOT NULL,
    sha TEXT NOT NULL,
    marked_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, branch)
);

--rollback DROP TABLE architecture_conformance_dirty;
