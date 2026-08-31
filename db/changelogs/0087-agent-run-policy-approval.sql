-- Pilot Track PT-6.2/PT-6.3: durable human decisions for a gated Agent Run.
-- The evaluation remains immutable; an approval points at the exact gated
-- evaluation and its server-computed facts hash, so it cannot be reused for
-- a different action or changed scope.
--liquibase formatted sql

--changeset ai-author:0087-agent-run-policy-approval
ALTER TABLE agent_run_policy_evaluation
    ADD COLUMN facts_hash TEXT NOT NULL DEFAULT '';

CREATE TABLE agent_run_policy_approval (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    agent_run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    policy_evaluation_id UUID NOT NULL REFERENCES agent_run_policy_evaluation(id) ON DELETE CASCADE,
    action TEXT NOT NULL,
    risk_class TEXT NOT NULL CHECK (risk_class IN ('LOW', 'MEDIUM', 'HIGH')),
    facts_hash TEXT NOT NULL,
    approved_by TEXT NOT NULL,
    approver_kind TEXT NOT NULL CHECK (approver_kind = 'human'),
    reason TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (agent_run_id, policy_evaluation_id)
);

CREATE INDEX agent_run_policy_approval_run_idx
    ON agent_run_policy_approval (agent_run_id, created_at DESC);

--rollback DROP INDEX agent_run_policy_approval_run_idx;
--rollback DROP TABLE agent_run_policy_approval;
--rollback ALTER TABLE agent_run_policy_evaluation DROP COLUMN facts_hash;
