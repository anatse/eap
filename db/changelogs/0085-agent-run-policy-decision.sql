-- Pilot Track PT-6: immutable, explainable policy result for one Agent Run.
-- The facts and decision are JSONB so adding a policy signal is additive;
-- policy_version makes old decisions reproducible after v1 evolves.
--liquibase formatted sql

--changeset ai-author:0085-agent-run-policy-decision
CREATE TABLE agent_run_policy_decision (
    id UUID PRIMARY KEY,
    agent_run_id UUID NOT NULL UNIQUE REFERENCES agent_run(id) ON DELETE CASCADE,
    policy_version TEXT NOT NULL,
    risk_class TEXT NOT NULL CHECK (risk_class IN ('LOW', 'MEDIUM', 'HIGH')),
    facts JSONB NOT NULL,
    decision JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX agent_run_policy_decision_run_idx
    ON agent_run_policy_decision (agent_run_id, created_at DESC);

--rollback DROP INDEX agent_run_policy_decision_run_idx;
--rollback DROP TABLE agent_run_policy_decision;
