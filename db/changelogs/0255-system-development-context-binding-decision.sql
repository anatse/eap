--liquibase formatted sql

-- Keep the owner's choice distinct in the history: restoring a generation
-- preserves its identity, while selecting a new generation fences old work.
--changeset ai-author:0255-system-development-context-binding-decision
ALTER TABLE spec_change_target_decision
    ADD COLUMN decision_kind TEXT NOT NULL DEFAULT 'NEW_GENERATION'
        CHECK (decision_kind IN ('RESTORE', 'NEW_GENERATION'));

ALTER TABLE spec_change_target_decision
    DROP CONSTRAINT spec_change_target_decision_spec_change_id_line_id_repo_id__key;

CREATE UNIQUE INDEX spec_change_target_decision_idempotency_idx
    ON spec_change_target_decision (spec_change_id, line_id, repo_id, actor, reason, observed_sha, decision_kind);

--rollback DROP INDEX spec_change_target_decision_idempotency_idx;
--rollback ALTER TABLE spec_change_target_decision DROP COLUMN decision_kind;
--rollback ALTER TABLE spec_change_target_decision ADD CONSTRAINT spec_change_target_decision_spec_change_id_line_id_repo_id_actor_reason_observed_sha_key UNIQUE (spec_change_id, line_id, repo_id, actor, reason, observed_sha);
