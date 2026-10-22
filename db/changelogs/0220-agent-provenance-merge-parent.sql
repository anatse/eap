--liquibase formatted sql

--changeset ai-author:0220-agent-provenance-merge-parent
-- propose-onto-existing-branch 2.1 (REQ-PEB-003): a propose_file_change that merges a second parent into an existing branch records that
-- parent next to the commit it made, so the trace says it was a merge without reading git objects. NULL for any other write.
ALTER TABLE agent_provenance ADD COLUMN merge_parent_sha TEXT;

--rollback ALTER TABLE agent_provenance DROP COLUMN merge_parent_sha;
