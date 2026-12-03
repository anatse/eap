-- Pilot Track PT-5: durable feedback facts associated with an Agent Run.
-- Kafka delivery is at-least-once, therefore the event key is unique per run
-- and duplicate deliveries become harmless no-ops.
--liquibase formatted sql

--changeset ai-author:0083-agent-run-feedback-event
CREATE TABLE agent_run_feedback_event (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    agent_run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    event_key TEXT NOT NULL,
    topic TEXT NOT NULL,
    merge_request_id UUID,
    repo_id UUID,
    sha TEXT,
    context TEXT,
    conclusion TEXT,
    payload JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (agent_run_id, event_key)
);

CREATE INDEX agent_run_feedback_event_run_created_idx
    ON agent_run_feedback_event (agent_run_id, created_at DESC, id DESC);

--rollback DROP INDEX agent_run_feedback_event_run_created_idx;
--rollback DROP TABLE agent_run_feedback_event;
