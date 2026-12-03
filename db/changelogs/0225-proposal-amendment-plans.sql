--liquibase formatted sql

--changeset codex:0225-proposal-amendment-plans
ALTER TABLE conversation_proposal_request
    DROP CONSTRAINT conversation_proposal_request_request_mode_check,
    DROP CONSTRAINT conversation_proposal_request_revision_target_check;

ALTER TABLE conversation_proposal_request
    ADD CONSTRAINT conversation_proposal_request_request_mode_check
        CHECK (request_mode IN ('initial', 'revision', 'amendment')),
    ADD CONSTRAINT conversation_proposal_request_revision_target_check
    CHECK (
        (request_mode = 'initial' AND target_merge_request_id IS NULL AND expected_base_sha IS NULL)
        OR
        (request_mode IN ('revision', 'amendment') AND target_merge_request_id IS NOT NULL AND expected_base_sha ~ '^[0-9a-f]{40}$')
    );

ALTER TABLE spec_execution_plan
    DROP CONSTRAINT spec_execution_plan_spec_change_id_key,
    ADD COLUMN version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
    ADD CONSTRAINT spec_execution_plan_change_version_key UNIQUE (spec_change_id, version);

--rollback ALTER TABLE spec_execution_plan DROP CONSTRAINT spec_execution_plan_change_version_key, DROP COLUMN version, ADD CONSTRAINT spec_execution_plan_spec_change_id_key UNIQUE (spec_change_id);
--rollback ALTER TABLE conversation_proposal_request DROP CONSTRAINT conversation_proposal_request_revision_target_check;
--rollback ALTER TABLE conversation_proposal_request DROP CONSTRAINT conversation_proposal_request_request_mode_check;
--rollback ALTER TABLE conversation_proposal_request ADD CONSTRAINT conversation_proposal_request_request_mode_check CHECK (request_mode IN ('initial', 'revision'));
--rollback ALTER TABLE conversation_proposal_request ADD CONSTRAINT conversation_proposal_request_revision_target_check CHECK ((request_mode = 'initial' AND target_merge_request_id IS NULL AND expected_base_sha IS NULL) OR (request_mode = 'revision' AND target_merge_request_id IS NOT NULL AND expected_base_sha ~ '^[0-9a-f]{40}$'));
