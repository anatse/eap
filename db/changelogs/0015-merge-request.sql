--liquibase formatted sql

-- Phase 2 (P2-4, `P2-T3`, `ARCHITECTURE.md` §4.4's ER sketch): the
-- `MERGE_REQUEST` table. Owned directly by `crates/metadata`
-- (`merge_request.rs`), the same module that already owns
-- `branch_protection`/`organization`/`role_binding` -- this is core
-- repository-adjacent metadata, not a domain-specific table routed around
-- `metadata` the way `secret`/`audit_event`/`webhook_config` were (those
-- were each their own owning module's call; an MR is squarely
-- `metadata`'s existing territory).
--
-- `target_branch`/`source_branch` are short branch names (no
-- `refs/heads/` prefix), matching `branch_protection.pattern`'s own
-- convention -- resolved to real refs/oids via `GitBackend::list_refs` at
-- use time, never stored as a stale oid snapshot.
--
-- `source_repo_id` and `target_repo_id` are independent on purpose
-- (§4.6: "a PR from a fork into its upstream isn't a special case ... it's
-- the general case with source_repo_id != target_repo_id"); both
-- reference `repository(id)` directly, no constraint that they share a
-- fork network -- an MR across two entirely unrelated repos is a bad
-- *merge* (no common ancestor, `merge_base` will say so) but not
-- something the schema itself needs to forbid.
--
-- State machine, precisely (see `apps/server::merge_requests` for
-- enforcement): `status` moves open -> {merged, closed} only, both
-- terminal -- no reopen (not in this task's DoD, and GitHub/GitLab-style
-- "reopen" is a real, separate feature this task doesn't build). `is_draft`
-- is an independent flag, only meaningful while `status = 'open'`
-- (`mark_ready` flips it false; `merge` refuses while it's true).

--changeset ai-author:0015-merge-request-table
CREATE TABLE merge_request (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    target_repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    target_branch TEXT NOT NULL,
    source_repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    source_branch TEXT NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    author_subject TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'merged', 'closed')),
    is_draft BOOLEAN NOT NULL DEFAULT false,
    -- Set only on a successful merge -- the new commit `GitBackend::
    -- create_commit` produced on `target_branch`. `ARCHITECTURE.md` §4.4's
    -- "MERGE_REQUEST produces on merge MERGE_EVENT" names a dedicated
    -- provenance table this task does not build (raw-push merge-commit
    -- detection is a real, separate feature -- see the P2-4 context-log
    -- entry); this column is P2-4's own, narrower record of the same fact
    -- for merges that went through this exact code path.
    merge_commit_oid TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    merged_at TIMESTAMPTZ,
    closed_at TIMESTAMPTZ
);

CREATE INDEX merge_request_target_repo_status_idx ON merge_request (target_repo_id, status);

--rollback DROP INDEX merge_request_target_repo_status_idx;
--rollback DROP TABLE merge_request;
