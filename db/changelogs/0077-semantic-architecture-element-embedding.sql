--liquibase formatted sql

-- GPT-10d / OpenSpec `semantic-architecture-search`: architecture elements
-- have a different identity and freshness contract from source files and
-- OpenSpec requirements.
--changeset ai-author:0077-semantic-architecture-element-embedding
CREATE TABLE architecture_element_embedding (
    element_id UUID NOT NULL REFERENCES arch_element(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    stable_id TEXT,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    source_sha TEXT NOT NULL,
    model_id TEXT NOT NULL,
    embedding vector(384) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (element_id, model_id)
);
CREATE INDEX architecture_element_embedding_hnsw_cosine_idx
    ON architecture_element_embedding USING hnsw (embedding vector_cosine_ops);
CREATE INDEX architecture_element_embedding_repo_idx
    ON architecture_element_embedding (repo_id, model_id);

--rollback DROP INDEX architecture_element_embedding_repo_idx;
--rollback DROP INDEX architecture_element_embedding_hnsw_cosine_idx;
--rollback DROP TABLE architecture_element_embedding;
