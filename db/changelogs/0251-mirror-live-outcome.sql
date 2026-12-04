--liquibase formatted sql

-- REQ-RMR-013: the repository list shows the mirror's *live* health, not the
-- latest no-op. `last_*_status` keeps the literal latest attempt (including
-- `nothing`); `last_*_outcome` keeps the latest attempt that actually moved
-- data or failed, so a quiet pull does not paint a healthy mirror grey.
--changeset ai-author:0251-mirror-live-outcome
ALTER TABLE mirror_config ADD COLUMN last_pull_outcome TEXT NULL;
ALTER TABLE mirror_config ADD COLUMN last_push_outcome TEXT NULL;

UPDATE mirror_config SET last_pull_outcome = last_pull_status WHERE last_pull_status IS NOT NULL AND last_pull_status <> 'nothing';
UPDATE mirror_config SET last_push_outcome = last_push_status WHERE last_push_status IS NOT NULL AND last_push_status <> 'nothing';

--rollback ALTER TABLE mirror_config DROP COLUMN last_pull_outcome;
--rollback ALTER TABLE mirror_config DROP COLUMN last_push_outcome;
