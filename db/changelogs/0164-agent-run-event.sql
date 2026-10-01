--liquibase formatted sql

--changeset ai-author:0164-agent-run-event
-- agent-coding-iteration REQ-ACI-005 (task 5.1): the stage milestones of an attempt -- a fixed list of worker
-- events (context injected, skill variant, plan accepted, evidence test named, advisor consulted, ...) sent
-- by the worker under the run's own grant, so the chain view can show what an attempt did and not only how
-- it ended. Not a log: the list is fixed by the platform, each row is small, and a run keeps a bounded number.
CREATE TABLE agent_run_event (
    run_id      UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    seq         INTEGER NOT NULL CHECK (seq >= 1),
    event       TEXT NOT NULL,
    data        JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(data) = 'object' AND octet_length(data::text) <= 8192),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, seq)
);

--rollback DROP TABLE agent_run_event;
