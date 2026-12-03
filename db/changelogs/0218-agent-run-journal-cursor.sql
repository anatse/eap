--liquibase formatted sql

--changeset ai-author:0218-agent-run-journal-cursor
-- The last journal `seq` a run's worker issued, announced when the run ended under it (the platform ended a propose run inside
-- submit_proposal, or the terminal transition came before the last entries were sent). A run that is over takes journal entries up to this
-- cursor and none above it. NULL: nothing was announced, and an ended run takes no entry. Set once.
ALTER TABLE agent_run ADD COLUMN journal_cursor INTEGER CHECK (journal_cursor IS NULL OR journal_cursor >= 1);

--rollback ALTER TABLE agent_run DROP COLUMN journal_cursor;
