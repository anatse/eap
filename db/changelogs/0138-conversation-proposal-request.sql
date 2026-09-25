--liquibase formatted sql

--changeset ai-author:0138-conversation-proposal-request
-- A person asking an agent to write the proposal for an approved conversation
-- (`agent-authored-proposal`). Like an explore request, the link between the
-- session and the agent task is what lets a run write into *this* session and no
-- other: the platform looks the session up from the run's own task.
CREATE TABLE conversation_proposal_request (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    session_id UUID NOT NULL REFERENCES conversation_session(id) ON DELETE CASCADE,
    agent_task_id UUID NOT NULL UNIQUE REFERENCES agent_task(id) ON DELETE CASCADE,
    client_event_id TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    instruction TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (session_id, client_event_id)
);

CREATE INDEX conversation_proposal_request_session_idx
    ON conversation_proposal_request(session_id, created_at DESC);

--rollback DROP TABLE conversation_proposal_request;
