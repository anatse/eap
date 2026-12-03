--liquibase formatted sql

--changeset ai-author:0127-conversation-explore-request
-- A human asking an explorer a question inside a conversation. The link
-- between the session and the agent task that answers it is what lets a run
-- publish into *this* session and no other: the run proves nothing by naming
-- a session, the platform looks the session up from the run's own task.
CREATE TABLE conversation_explore_request (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    session_id UUID NOT NULL REFERENCES conversation_session(id) ON DELETE CASCADE,
    agent_task_id UUID NOT NULL UNIQUE REFERENCES agent_task(id) ON DELETE CASCADE,
    client_event_id TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    question TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (session_id, client_event_id)
);

CREATE INDEX conversation_explore_request_session_idx
    ON conversation_explore_request(session_id, created_at DESC);

--rollback DROP TABLE conversation_explore_request;
