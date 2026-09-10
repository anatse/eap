--liquibase formatted sql

-- `agent-writes-carry-their-trace` task 1.2-1.4 (REQ-AGENT-SDD-035). When
-- an agent-token write is evaluated against `agent_write_trace_policy`
-- (0099), the resolved requirement's *source* -- which level said
-- "require" or "off" -- is recorded on the resulting provenance row, so a
-- repository that turned the requirement off is visible in the audit
-- trail rather than silently absent from it.
--
-- NULL means the policy was not evaluated for this row: a human-token
-- write, or a row written before this migration.

--changeset ai-author:0100-agent-provenance-trace-policy-source
ALTER TABLE agent_provenance ADD COLUMN trace_policy_source TEXT;

--rollback ALTER TABLE agent_provenance DROP COLUMN trace_policy_source;
