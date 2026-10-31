--liquibase formatted sql

--changeset ai-author:0227-agent-run-context-mode
-- The arm of the context A/B comparison (context-ab-eval, REQ-CAB-001) is a deployment setting pinned on the run when it is
-- created, as gateway_mode is. A run created before this column, and one on a deployment without the setting, is compiled.
ALTER TABLE agent_run
    ADD COLUMN context_mode TEXT NOT NULL DEFAULT 'compiled'
    CHECK (context_mode IN ('compiled', 'legacy'));

--rollback ALTER TABLE agent_run DROP COLUMN context_mode;
