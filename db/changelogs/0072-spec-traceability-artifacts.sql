--liquibase formatted sql

-- Phase 9e: explicit origin links for agent-produced artifacts. The
-- provenance ledger previously retained only a free-text resource_ref
-- (branch name, MR id, or decision id), which is insufficient to prove that
-- an artifact belongs to a particular specification change. Nullable fields
-- preserve old activity rows honestly; no historical relationship is guessed.
--changeset ai-author:0072-spec-traceability-artifacts
ALTER TABLE agent_provenance
    ADD COLUMN repository_change_id UUID REFERENCES repository_change(id),
    ADD COLUMN agent_task_id UUID REFERENCES agent_task(id),
    ADD COLUMN commit_sha TEXT,
    ADD COLUMN merge_request_id UUID REFERENCES merge_request(id),
    ADD CONSTRAINT agent_provenance_trace_pair_chk
        CHECK ((repository_change_id IS NULL) = (agent_task_id IS NULL));

CREATE INDEX agent_provenance_repository_change_idx
    ON agent_provenance (repository_change_id, created_at DESC)
    WHERE repository_change_id IS NOT NULL;

--rollback DROP INDEX agent_provenance_repository_change_idx;
--rollback ALTER TABLE agent_provenance DROP CONSTRAINT agent_provenance_trace_pair_chk;
--rollback ALTER TABLE agent_provenance DROP COLUMN merge_request_id, DROP COLUMN commit_sha, DROP COLUMN agent_task_id, DROP COLUMN repository_change_id;
