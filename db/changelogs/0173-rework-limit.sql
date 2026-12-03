--liquibase formatted sql

-- mvp-ai-programming-path 4.4: a failed check makes a rework task, and a repository bounds how many a check
-- context may breed in a row. The limit is the repository's setting; a stop is the record that the limit was
-- reached for a context, until that context turns green.
--changeset ai-author:0173-rework-limit
CREATE TABLE repo_rework_limit (
    repo_id UUID PRIMARY KEY REFERENCES repository(id) ON DELETE CASCADE,
    max_consecutive INTEGER NOT NULL CHECK (max_consecutive BETWEEN 1 AND 50),
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE agent_rework_stop (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    context TEXT NOT NULL,
    source_sha TEXT NOT NULL,
    consecutive INTEGER NOT NULL,
    reached_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, context)
);

--rollback DROP TABLE agent_rework_stop;
--rollback DROP TABLE repo_rework_limit;
