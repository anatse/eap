--liquibase formatted sql

--changeset ai-author:0219-agent-provenance-previous-commit
-- propose-onto-existing-branch 1.3 (REQ-PEB-002): a propose_file_change that appends to an existing branch records the tip it was built on
-- next to the commit it made, so the trace shows what the branch was before. NULL for a write that creates its branch or has no such tip.
ALTER TABLE agent_provenance ADD COLUMN previous_commit_sha TEXT;

--rollback ALTER TABLE agent_provenance DROP COLUMN previous_commit_sha;
