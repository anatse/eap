--liquibase formatted sql

-- managed-mr-ai-review task 4.3 / REQ-CR-022: eval runs are separate from
-- MR-bound reviewer results and therefore cannot publish comments or affect a gate.

--changeset ai-author:0252-ai-review-eval
CREATE TABLE ai_review_eval_run (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    dataset_version TEXT NOT NULL CHECK (length(btrim(dataset_version)) > 0),
    expected_cases INTEGER NOT NULL CHECK (expected_cases > 0),
    status TEXT NOT NULL CHECK (status IN ('running', 'completed', 'incomplete', 'failed')),
    profile_versions JSONB NOT NULL CHECK (jsonb_typeof(profile_versions) = 'array'),
    report JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ,
    CHECK ((status = 'running' AND finished_at IS NULL) OR (status <> 'running' AND finished_at IS NOT NULL))
);

CREATE TABLE ai_review_eval_case (
    eval_run_id UUID NOT NULL REFERENCES ai_review_eval_run(id) ON DELETE CASCADE,
    case_id TEXT NOT NULL CHECK (length(btrim(case_id)) > 0),
    profile_role TEXT NOT NULL CHECK (profile_role IN ('reviewer', 'supervisor')),
    profile_id UUID NOT NULL,
    profile_version INTEGER NOT NULL CHECK (profile_version > 0),
    agent_task_id UUID NOT NULL UNIQUE REFERENCES agent_task(id) ON DELETE CASCADE,
    agent_run_id UUID UNIQUE REFERENCES agent_run(id) ON DELETE SET NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'completed', 'incomplete', 'unavailable')),
    result JSONB,
    usage_receipts JSONB,
    cost_micros BIGINT CHECK (cost_micros >= 0),
    latency_ms BIGINT CHECK (latency_ms >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    PRIMARY KEY (eval_run_id, case_id, profile_id, profile_version),
    CHECK ((status IN ('completed', 'incomplete', 'unavailable') AND completed_at IS NOT NULL) OR
           (status IN ('queued', 'running') AND completed_at IS NULL))
);

CREATE INDEX ai_review_eval_case_agent_run_idx ON ai_review_eval_case (agent_run_id) WHERE agent_run_id IS NOT NULL;

--rollback DROP TABLE ai_review_eval_case;
--rollback DROP TABLE ai_review_eval_run;
