--liquibase formatted sql

--changeset ai-author:0137-agent-run-source
-- What a run's own read tools returned (`agent-authored-proposal`, REQ-AAP-005): a
-- proposal may cite a file or a requirement only if this run was actually given it. The
-- ledger is written by the platform from tool results, never from what the agent says.
CREATE TABLE agent_run_source (
    agent_run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('file', 'requirement')),
    reference TEXT NOT NULL,
    tool TEXT NOT NULL,
    first_seen_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (agent_run_id, kind, reference)
);

--rollback DROP TABLE agent_run_source;
