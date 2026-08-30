--liquibase formatted sql

-- GPT-10c / OpenSpec `semantic-specification-search`: requirements are a
-- separate semantic corpus. Their projection rows are replaced on import,
-- so the FK intentionally lets a spec reimport cascade stale vectors before
-- the current projection is indexed again.
--changeset ai-author:0076-semantic-spec-requirement-embedding
CREATE TABLE spec_requirement_embedding (
    requirement_id UUID NOT NULL REFERENCES spec_requirement(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    capability_key TEXT NOT NULL,
    requirement_key TEXT NOT NULL,
    name TEXT NOT NULL,
    text TEXT NOT NULL,
    source_sha TEXT NOT NULL,
    model_id TEXT NOT NULL,
    embedding vector(384) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (requirement_id, model_id)
);
CREATE INDEX spec_requirement_embedding_hnsw_cosine_idx
    ON spec_requirement_embedding USING hnsw (embedding vector_cosine_ops);
CREATE INDEX spec_requirement_embedding_repo_idx
    ON spec_requirement_embedding (repo_id, model_id);

--rollback DROP INDEX spec_requirement_embedding_repo_idx;
--rollback DROP INDEX spec_requirement_embedding_hnsw_cosine_idx;
--rollback DROP TABLE spec_requirement_embedding;
