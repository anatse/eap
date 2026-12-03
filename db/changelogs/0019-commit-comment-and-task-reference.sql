--liquibase formatted sql

-- Phase 2 (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8): commit comments
-- (general or inline, independent of any MR) and task-reference
-- extraction. Three tables, each owned by its own `crates/metadata`
-- submodule, matching every other split in this section.
--
-- `commit_comment`: `file_path`/`line` both `NULL` for a general comment,
-- both set for an inline (file + line) one -- no separate "kind" column,
-- since the two are already distinguishable by whether the location
-- fields are present.
--
-- `task_reference_pattern`: an org's own configured extraction rules
-- ("a Jira project-key regex, `Fixes #123` for the platform's own
-- issues," this section's own examples) -- `tracker_name` says which
-- `TaskTrackerConnector` implementation resolves/transitions a match
-- (`apps/server::task_tracker` picks the impl by this name). Org-scoped,
-- not repo-scoped, matching how branch-protection's own org requirement
-- (Finding 4, Phase 1) already established "policy needs an org to
-- attach to" for a structurally similar case.
--
-- `task_reference`: one row per (commit, matched reference) --
-- `UNIQUE(repo_id, sha, reference_text)` is the idempotency key the
-- P2-6 indexer's own extraction step (a commit's message never changes
-- once committed, so re-extracting from the same commit is always a
-- no-op re-insert) upserts on, the identical shape `commit_index` itself
-- already uses for the same reason. `resolved_title` is nullable and
-- filled in best-effort, separately from extraction itself (`resolve()`
-- is "best-effort and async... a Jira outage delays [it], never blocks a
-- push," this section's own words) -- a row with `resolved_title IS
-- NULL` is a fact ("this reference was seen") that doesn't yet have a
-- human-readable title, not a failed extraction.

--changeset ai-author:0019-commit-comment-table
CREATE TABLE commit_comment (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    sha TEXT NOT NULL,
    author_subject TEXT NOT NULL,
    body TEXT NOT NULL,
    file_path TEXT,
    line INT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX commit_comment_repo_sha_idx ON commit_comment (repo_id, sha);

--rollback DROP INDEX commit_comment_repo_sha_idx;
--rollback DROP TABLE commit_comment;

--changeset ai-author:0019-task-reference-pattern-table
CREATE TABLE task_reference_pattern (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    tracker_name TEXT NOT NULL,
    pattern TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (org_id, pattern)
);

--rollback DROP TABLE task_reference_pattern;

--changeset ai-author:0019-task-reference-table
CREATE TABLE task_reference (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    sha TEXT NOT NULL,
    reference_text TEXT NOT NULL,
    tracker_name TEXT NOT NULL,
    resolved_title TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, sha, reference_text)
);

CREATE INDEX task_reference_repo_sha_idx ON task_reference (repo_id, sha);

--rollback DROP INDEX task_reference_repo_sha_idx;
--rollback DROP TABLE task_reference;
