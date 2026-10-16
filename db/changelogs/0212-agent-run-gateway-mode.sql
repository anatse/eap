--liquibase formatted sql

--changeset ai-author:0212-agent-run-gateway-mode
-- The selected gateway behavior is a run-time decision. Old and non-managed
-- runs keep the compatible shadow behavior.
ALTER TABLE agent_run
    ADD COLUMN gateway_mode TEXT NOT NULL DEFAULT 'shadow'
    CHECK (gateway_mode IN ('shadow', 'enforce'));

--rollback ALTER TABLE agent_run DROP COLUMN gateway_mode;
