-- Pilot Track PT-6.2/PT-6.3: one immutable policy result per run action.
-- The run-level decision remains the baseline; this table records the
-- server-observed facts and verdict for each concrete tool invocation.
--liquibase formatted sql

--changeset ai-author:0086-agent-run-policy-evaluation
CREATE TABLE agent_run_policy_evaluation (
    id UUID PRIMARY KEY,
    agent_run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    action TEXT NOT NULL,
    verdict TEXT NOT NULL CHECK (verdict IN ('allow', 'deny', 'escalate', 'human_gate')),
    policy_version TEXT NOT NULL,
    risk_class TEXT NOT NULL CHECK (risk_class IN ('LOW', 'MEDIUM', 'HIGH')),
    facts JSONB NOT NULL,
    decision JSONB NOT NULL,
    reason TEXT NOT NULL,
    requested_paths TEXT[] NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX agent_run_policy_evaluation_run_idx
    ON agent_run_policy_evaluation (agent_run_id, created_at ASC);

--rollback DROP INDEX agent_run_policy_evaluation_run_idx;
--rollback DROP TABLE agent_run_policy_evaluation;
