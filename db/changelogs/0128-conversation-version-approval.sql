--liquibase formatted sql

-- A human approval is immutable evidence for one exact conversation version.
-- The session's current version is only a pointer; it must not erase the
-- previous approval when a clarification produces a new version.
--changeset ai-author:0128-conversation-version-approval
CREATE TABLE conversation_version_approval (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id UUID NOT NULL REFERENCES conversation_session(id) ON DELETE CASCADE,
    previous_intent_sha TEXT,
    previous_spec_sha TEXT,
    intent_sha TEXT NOT NULL,
    spec_sha TEXT NOT NULL,
    approved_by TEXT NOT NULL,
    clarification_event_id UUID REFERENCES conversation_event(id) ON DELETE SET NULL,
    impact JSONB NOT NULL DEFAULT '{}'::jsonb,
    applicable_task_ids UUID[] NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (session_id, intent_sha, spec_sha)
);

CREATE INDEX conversation_version_approval_session_idx
    ON conversation_version_approval (session_id, created_at DESC);

--rollback DROP INDEX conversation_version_approval_session_idx;
--rollback DROP TABLE conversation_version_approval;
