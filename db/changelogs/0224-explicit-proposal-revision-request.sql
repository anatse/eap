--liquibase formatted sql

--changeset codex:0224-explicit-proposal-revision-request
ALTER TABLE conversation_proposal_request
    ADD COLUMN request_mode TEXT NOT NULL DEFAULT 'initial'
        CHECK (request_mode IN ('initial', 'revision')),
    ADD COLUMN target_merge_request_id UUID REFERENCES merge_request(id) ON DELETE RESTRICT,
    ADD COLUMN expected_base_sha TEXT;

ALTER TABLE conversation_proposal_request
    ADD CONSTRAINT conversation_proposal_request_revision_target_check
    CHECK (
        (request_mode = 'initial' AND target_merge_request_id IS NULL AND expected_base_sha IS NULL)
        OR
        (request_mode = 'revision' AND target_merge_request_id IS NOT NULL AND expected_base_sha ~ '^[0-9a-f]{40}$')
    );

CREATE INDEX conversation_proposal_request_revision_target_idx
    ON conversation_proposal_request(target_merge_request_id)
    WHERE target_merge_request_id IS NOT NULL;

--rollback DROP INDEX conversation_proposal_request_revision_target_idx;
--rollback ALTER TABLE conversation_proposal_request DROP CONSTRAINT conversation_proposal_request_revision_target_check;
--rollback ALTER TABLE conversation_proposal_request DROP COLUMN expected_base_sha, DROP COLUMN target_merge_request_id, DROP COLUMN request_mode;
