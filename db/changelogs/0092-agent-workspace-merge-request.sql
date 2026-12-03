--liquibase formatted sql

-- Task 1.1 of openspec/changes/cross-repo-change-set (design.md, decisions
-- Р2/Р3): links a workspace repository's branch to the merge request that
-- lands it.
--
-- **The link lives on `agent_workspace_repository`, not on
-- `repository_change`.** A `repository_change` may have several workspaces
-- created against it over time (a retry, a different agent, reopened work),
-- so a merge-request column there would be ambiguous about which attempt it
-- names. `agent_workspace_repository`'s own cardinality is honest: one
-- workspace, one repository, one merge request. "Which merge request does
-- this repository_change have" is answered by a join, not a stored column --
-- the same "don't store what you can compute" reasoning `repository_change`'s
-- own status already follows relative to real merge-request state.
--
-- **Branch creation and merge-request opening are separate lifecycles on the
-- same row.** The existing `status`/`error` pair means the *branch*; a
-- reused status could not express "branch created, merge request failed",
-- which is exactly the state the PARTIAL scenario in the change's own spec
-- delta is about. `mr_status` starts `NULL` (no merge request attempted yet,
-- the ordinary state before `open_change_set` runs) and only ever becomes
-- non-null once opening is attempted -- unlike branch `status`, which always
-- has a value from row creation.
--changeset ai-author:0092-agent-workspace-merge-request
ALTER TABLE agent_workspace_repository
    ADD COLUMN merge_request_id UUID REFERENCES merge_request(id) ON DELETE SET NULL,
    ADD COLUMN mr_status TEXT CHECK (mr_status IN ('PENDING', 'OPENED', 'FAILED')),
    ADD COLUMN mr_error TEXT;

-- Enforced the same way `spec_change.system_id`/`spec_source.parse_error`
-- pairs already are in this schema: a state and its explanation move
-- together, so a `FAILED` row can never be silently missing its `mr_error`
-- and an `OPENED` row can never carry a stale one.
-- `COALESCE(mr_status, 'NONE')` rather than a bare `mr_status = 'FAILED'`
-- comparison: SQL's three-valued logic makes `NULL = 'FAILED'` itself `NULL`,
-- which a `CHECK` treats as satisfied rather than violated -- silently
-- admitting a `NULL` status with a non-null `mr_error`, the exact "no status
-- but somehow an error" state this constraint exists to reject. Coalescing
-- first keeps every branch a definite `true`/`false`.
ALTER TABLE agent_workspace_repository
    ADD CONSTRAINT agent_workspace_repository_mr_error_matches_status
    CHECK ((COALESCE(mr_status, 'NONE') = 'FAILED') = (mr_error IS NOT NULL));

CREATE INDEX agent_workspace_repository_merge_request_idx ON agent_workspace_repository (merge_request_id) WHERE merge_request_id IS NOT NULL;

--rollback DROP INDEX agent_workspace_repository_merge_request_idx;
--rollback ALTER TABLE agent_workspace_repository DROP CONSTRAINT agent_workspace_repository_mr_error_matches_status;
--rollback ALTER TABLE agent_workspace_repository DROP COLUMN mr_error;
--rollback ALTER TABLE agent_workspace_repository DROP COLUMN mr_status;
--rollback ALTER TABLE agent_workspace_repository DROP COLUMN merge_request_id;
