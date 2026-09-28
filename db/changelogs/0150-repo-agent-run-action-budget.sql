--liquibase formatted sql

--changeset ai-author:0150-repo-agent-run-action-budget
CREATE TABLE agent_run_action_budget_override (
    repo_id UUID PRIMARY KEY REFERENCES repository(id) ON DELETE CASCADE,
    low_actions BIGINT CHECK (low_actions IS NULL OR low_actions >= 0),
    medium_actions BIGINT CHECK (medium_actions IS NULL OR medium_actions >= 0),
    high_actions BIGINT CHECK (high_actions IS NULL OR high_actions >= 0),
    updated_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

--rollback DROP TABLE agent_run_action_budget_override;