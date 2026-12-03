--liquibase formatted sql

-- `agent-task-orchestration` task 2.1 (proposal п.3, no requirement id:
-- this column carries no MUST of its own, only the tag that travels in
-- `task_status_changed`'s payload -- REQ-AEP-005's own scenario covers
-- that). Free-text labels a task carries for whichever harness picks it
-- up to interpret ("load the skill named 'grill-me' if I have it") --
-- the platform deliberately does not store, load, version, or validate
-- the *content* of a tag (decided in interview: a skill marketplace is
-- explicitly out of scope for this change). Only the *form* is
-- enforced, and only at the REST/MCP layer (`validate_skill_tags`),
-- same split `webhook_config.events`'s own `validate_events` already
-- draws between what the database enforces structurally and what the
-- application layer refuses before a bad value ever reaches SQL.

--changeset ai-author:0105-agent-task-skill-tags
ALTER TABLE agent_task ADD COLUMN skill_tags TEXT[] NOT NULL DEFAULT '{}';

--rollback ALTER TABLE agent_task DROP COLUMN skill_tags;
