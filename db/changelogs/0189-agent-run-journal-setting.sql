--liquibase formatted sql

--changeset ai-author:0189-agent-run-journal-setting
-- agent-images-and-run-journal 2.1 (REQ-ARJ-001): the detailed managed-agent journal is an organization setting, off by default,
-- with a retention of 1..365 days. A run takes the value when it is created and keeps it: switching the setting mid-run does not
-- give a run half a journal, and the run shows whether a journal was written for it.
ALTER TABLE organization ADD COLUMN agent_run_journal_enabled BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE organization ADD COLUMN agent_run_journal_retention_days INTEGER NOT NULL DEFAULT 30
    CHECK (agent_run_journal_retention_days BETWEEN 1 AND 365);
ALTER TABLE agent_run ADD COLUMN journal_enabled BOOLEAN NOT NULL DEFAULT false;

--rollback ALTER TABLE agent_run DROP COLUMN journal_enabled;
--rollback ALTER TABLE organization DROP COLUMN agent_run_journal_retention_days;
--rollback ALTER TABLE organization DROP COLUMN agent_run_journal_enabled;
