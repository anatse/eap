-- Pilot Track PT-1: one durable object for one external agent execution.
-- The transport's MCP session_id remains useful attribution, but it is not a
-- lifecycle or ownership boundary. Nullable context/grant links are reserved
-- for the next Pilot Track slices and deliberately do not pretend those
-- entities already exist.
--changeset ai-author:0079-agent-run
CREATE TABLE agent_run (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    system_id UUID REFERENCES organization(id) ON DELETE SET NULL,
    spec_change_id UUID REFERENCES spec_change(id) ON DELETE SET NULL,
    agent_task_id UUID REFERENCES agent_task(id) ON DELETE SET NULL,
    repository_change_id UUID REFERENCES repository_change(id) ON DELETE SET NULL,
    parent_run_id UUID REFERENCES agent_run(id) ON DELETE SET NULL,
    subject TEXT NOT NULL,
    token_kind TEXT NOT NULL CHECK (token_kind IN ('human', 'agent')),
    harness TEXT NOT NULL,
    provider TEXT,
    model_id TEXT,
    status TEXT NOT NULL DEFAULT 'created'
        CHECK (status IN ('created', 'running', 'waiting_feedback', 'waiting_human', 'completed', 'failed', 'cancelled', 'timed_out')),
    context_pack_id UUID,
    grant_id UUID,
    started_at TIMESTAMPTZ,
    finished_at TIMESTAMPTZ,
    input_tokens BIGINT,
    output_tokens BIGINT,
    reported_cost_micros BIGINT,
    usage_source TEXT,
    outcome TEXT,
    summary TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX agent_run_repo_created_idx ON agent_run (repo_id, created_at DESC, id DESC);
CREATE INDEX agent_run_subject_status_idx ON agent_run (subject, status, created_at DESC);

--rollback DROP INDEX agent_run_subject_status_idx;
--rollback DROP INDEX agent_run_repo_created_idx;
--rollback DROP TABLE agent_run;
