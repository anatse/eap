-- Agent work continuity 2.1: retention is an immutable expiry fact. Expired
-- checkpoints remain auditable but their artifacts are not served.
--changeset ai-author:0111-agent-checkpoint-retention
ALTER TABLE agent_checkpoint
    ADD COLUMN expires_at TIMESTAMPTZ NOT NULL DEFAULT (now() + interval '30 days');

CREATE INDEX agent_checkpoint_expiry_idx ON agent_checkpoint (expires_at);

--rollback DROP INDEX agent_checkpoint_expiry_idx;
--rollback ALTER TABLE agent_checkpoint DROP COLUMN expires_at;
