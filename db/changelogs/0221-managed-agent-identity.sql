--liquibase formatted sql

--changeset platform:0221-managed-agent-identity
ALTER TABLE agent_run ADD COLUMN agent_identity_id UUID;
ALTER TABLE commit_comment_review_history ADD COLUMN agent_identity_id UUID;

CREATE INDEX agent_run_identity_idx ON agent_run (agent_identity_id) WHERE agent_identity_id IS NOT NULL;

--rollback DROP INDEX agent_run_identity_idx; ALTER TABLE commit_comment_review_history DROP COLUMN agent_identity_id; ALTER TABLE agent_run DROP COLUMN agent_identity_id;
