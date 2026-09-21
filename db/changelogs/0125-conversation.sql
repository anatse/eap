--liquibase formatted sql

--changeset ai-author:0125-conversation
CREATE TABLE conversation_session (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    title TEXT,
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'archived')),
    next_sequence BIGINT NOT NULL DEFAULT 1 CHECK (next_sequence > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX conversation_session_repo_idx
    ON conversation_session(repo_id, updated_at DESC, id DESC);

CREATE TABLE conversation_event (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    session_id UUID NOT NULL REFERENCES conversation_session(id) ON DELETE CASCADE,
    sequence BIGINT NOT NULL CHECK (sequence > 0),
    client_event_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('message', 'tool', 'provenance', 'request')),
    actor_subject TEXT NOT NULL,
    payload JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (session_id, sequence),
    UNIQUE (session_id, client_event_id)
);

CREATE INDEX conversation_event_session_sequence_idx
    ON conversation_event(session_id, sequence);

--rollback DROP TABLE conversation_event;
--rollback DROP TABLE conversation_session;
