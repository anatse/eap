--liquibase formatted sql

-- REQ-RMR-009: pull and push bookkeeping is kept apart, so a successful pull
-- cannot hide a rejected push (and the other way round). Existing single-
-- direction mirrors keep their last state; a `both` mirror had no way to say
-- which direction the old row described, so both sides inherit it.
--changeset ai-author:0245-mirror-direction-status
ALTER TABLE mirror_config ADD COLUMN last_pull_status TEXT NULL;
ALTER TABLE mirror_config ADD COLUMN last_pull_synced_at TIMESTAMPTZ NULL;
ALTER TABLE mirror_config ADD COLUMN last_push_status TEXT NULL;
ALTER TABLE mirror_config ADD COLUMN last_push_synced_at TIMESTAMPTZ NULL;

UPDATE mirror_config
SET last_pull_status = last_sync_status, last_pull_synced_at = last_synced_at
WHERE direction IN ('pull', 'both');

UPDATE mirror_config
SET last_push_status = last_sync_status, last_push_synced_at = last_synced_at
WHERE direction IN ('push', 'both');

ALTER TABLE mirror_config DROP COLUMN last_sync_status;
ALTER TABLE mirror_config DROP COLUMN last_synced_at;

-- An empty transfer is its own terminal state, not a success (REQ-RMR-009).
ALTER TABLE mirror_sync_attempt DROP CONSTRAINT mirror_sync_attempt_status_check;
ALTER TABLE mirror_sync_attempt ADD CONSTRAINT mirror_sync_attempt_status_check CHECK (status IN ('running', 'success', 'partial', 'error', 'nothing'));

--rollback UPDATE mirror_sync_attempt SET status = 'success' WHERE status = 'nothing';
--rollback ALTER TABLE mirror_sync_attempt DROP CONSTRAINT mirror_sync_attempt_status_check;
--rollback ALTER TABLE mirror_sync_attempt ADD CONSTRAINT mirror_sync_attempt_status_check CHECK (status IN ('running', 'success', 'partial', 'error'));
--rollback ALTER TABLE mirror_config ADD COLUMN last_sync_status TEXT NULL;
--rollback ALTER TABLE mirror_config ADD COLUMN last_synced_at TIMESTAMPTZ NULL;
--rollback UPDATE mirror_config SET last_sync_status = COALESCE(last_push_status, last_pull_status), last_synced_at = COALESCE(last_push_synced_at, last_pull_synced_at);
--rollback ALTER TABLE mirror_config DROP COLUMN last_pull_status;
--rollback ALTER TABLE mirror_config DROP COLUMN last_pull_synced_at;
--rollback ALTER TABLE mirror_config DROP COLUMN last_push_status;
--rollback ALTER TABLE mirror_config DROP COLUMN last_push_synced_at;
