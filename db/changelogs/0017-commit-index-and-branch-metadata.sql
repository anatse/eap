--liquibase formatted sql

-- Phase 2 (P2-6, `P2-T5, part 1`, `ARCHITECTURE.md` §4.8): the
-- COMMIT/BRANCH_METADATA read-model. "A read-model, not a second source
-- of truth" -- the git object database remains authoritative; these
-- tables exist purely so search, comments, and task links have something
-- to join against without opening packfiles on every request, and are
-- fully rebuildable by replaying `RepositoryUpdated` from the beginning
-- (this migration's own comment, and the indexer's own idempotency
-- discipline, both name this explicitly).
--
-- **Not named `commit`** -- `COMMIT` is a reserved SQL keyword (a
-- transaction-control statement), so `commit_index` is used instead; the
-- table's own header comment says so rather than leaving the naming
-- choice unexplained next to ARCHITECTURE.md's literal "COMMIT" spelling.
--
-- Unlike `ref` (`0004-ref-read-model.sql`, deliberately no FK -- fed by a
-- git hook that must never fail on row-ordering against the metadata
-- table), both tables here ARE FK'd to `repository(id)`: they're
-- populated by a Kafka consumer reacting to `RepositoryUpdated`, which by
-- definition can only fire after the repository row already exists.
--
-- `commit_index`'s PK is `(repo_id, sha)` -- the task's own DoD names
-- this exact upsert key ("idempotency test ... upsert on (repo_id,
-- sha)"). `parents` is a plain `TEXT[]` (0 elements for a root commit, 2+
-- for a merge) rather than a join table -- a commit's parent list is
-- immutable once the commit exists, so there's no relational-integrity
-- benefit a join table would buy that this task's DoD needs.
--
-- `branch_metadata`'s PK is `(repo_id, ref_name)`, one-to-one with `REF`
-- (§3.3) -- `is_default` is computed for real from `GitBackend::
-- resolve_head`, not left permanently false; `description` has no writer
-- yet (no API sets it) and is simply NULL until one exists.

--changeset ai-author:0017-commit-index-table
CREATE TABLE commit_index (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    sha TEXT NOT NULL,
    parents TEXT[] NOT NULL DEFAULT '{}',
    author_name TEXT NOT NULL,
    author_email TEXT NOT NULL,
    author_time TIMESTAMPTZ NOT NULL,
    committer_name TEXT NOT NULL,
    committer_email TEXT NOT NULL,
    committer_time TIMESTAMPTZ NOT NULL,
    message TEXT NOT NULL,
    indexed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, sha)
);

--rollback DROP TABLE commit_index;

--changeset ai-author:0017-branch-metadata-table
CREATE TABLE branch_metadata (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    ref_name TEXT NOT NULL,
    is_default BOOLEAN NOT NULL DEFAULT false,
    description TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, ref_name)
);

--rollback DROP TABLE branch_metadata;
