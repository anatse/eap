-- Pilot Track PT-1: link an observed MCP action to its durable Agent Run.
-- Nullable for historical rows and for platform actions that predate Agent
-- Run adoption; no historical relationship is guessed.
--changeset ai-author:0080-agent-provenance-run-link
ALTER TABLE agent_provenance
    ADD COLUMN agent_run_id UUID REFERENCES agent_run(id) ON DELETE SET NULL;

CREATE INDEX agent_provenance_agent_run_idx
    ON agent_provenance (agent_run_id, created_at)
    WHERE agent_run_id IS NOT NULL;

--rollback DROP INDEX agent_provenance_agent_run_idx;
--rollback ALTER TABLE agent_provenance DROP COLUMN agent_run_id;
