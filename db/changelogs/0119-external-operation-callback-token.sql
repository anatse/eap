--liquibase formatted sql

-- agent-work-continuity task 2.4: one-time operation-scoped callback bearer.
-- The raw token is returned only when intent is created; only its hash is durable.
--changeset ai-author:0119-external-operation-callback-token
ALTER TABLE external_operation ADD COLUMN callback_token_hash TEXT;
ALTER TABLE external_operation ADD COLUMN callback_token_expires_at TIMESTAMPTZ;
ALTER TABLE external_operation ADD COLUMN callback_token_used_at TIMESTAMPTZ;

--rollback ALTER TABLE external_operation DROP COLUMN callback_token_used_at;
--rollback ALTER TABLE external_operation DROP COLUMN callback_token_expires_at;
--rollback ALTER TABLE external_operation DROP COLUMN callback_token_hash;
