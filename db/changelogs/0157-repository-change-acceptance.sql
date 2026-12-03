--liquibase formatted sql

-- Durable human decision for a repository change accepted without a conversation.
--changeset ai-author:0157-repository-change-acceptance
CREATE TABLE repository_change_acceptance (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repository_change_id UUID NOT NULL REFERENCES repository_change(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    commit_sha TEXT NOT NULL,
    accepted_by TEXT NOT NULL,
    client_event_id TEXT NOT NULL,
    accepted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, client_event_id),
    UNIQUE (repository_change_id, commit_sha)
);

--rollback DROP TABLE repository_change_acceptance;
