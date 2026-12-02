--liquibase formatted sql

--changeset ai-author:0244-ai-review-process
-- A process is declared on an organization node or overrides one repository.
-- Exact tag names are stored separately from ordered stage definitions.
CREATE TABLE ai_review_process (
    id UUID PRIMARY KEY,
    org_id UUID REFERENCES organization(id) ON DELETE CASCADE,
    repo_id UUID REFERENCES repository(id) ON DELETE CASCADE,
    tag TEXT NOT NULL CHECK (length(btrim(tag)) > 0),
    stages JSONB NOT NULL,
    supervisor_profile_id UUID NOT NULL REFERENCES catalog_entity(id),
    version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((org_id IS NULL) <> (repo_id IS NULL)),
    CHECK (jsonb_typeof(stages) = 'array' AND jsonb_array_length(stages) > 0)
);
CREATE UNIQUE INDEX ai_review_process_org_tag ON ai_review_process(org_id, tag) WHERE org_id IS NOT NULL;
CREATE UNIQUE INDEX ai_review_process_repo_tag ON ai_review_process(repo_id, tag) WHERE repo_id IS NOT NULL;

CREATE TABLE ai_review_process_history (
    process_id UUID NOT NULL,
    version INTEGER NOT NULL CHECK (version > 0),
    config JSONB NOT NULL,
    changed_by TEXT NOT NULL,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (process_id, version)
);

--rollback DROP TABLE ai_review_process_history;
--rollback DROP TABLE ai_review_process;
