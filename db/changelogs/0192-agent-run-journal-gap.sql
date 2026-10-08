--liquibase formatted sql

--changeset ai-author:0192-agent-run-journal-gap
-- agent-images-and-run-journal 2.3 (REQ-ARJ-006): a failure to record a journal entry never ends the run, but the run says its journal is
-- incomplete and from which entry. NULL means nothing is known to be missing.
ALTER TABLE agent_run ADD COLUMN journal_first_missing_seq INTEGER CHECK (journal_first_missing_seq IS NULL OR journal_first_missing_seq >= 1);

--rollback ALTER TABLE agent_run DROP COLUMN journal_first_missing_seq;
