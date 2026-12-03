--liquibase formatted sql

-- GPT-10e / OpenSpec `semantic-decision-search`: ADR-like decision records
-- are a platform-owned rationale source, distinct from files and commits.
--changeset ai-author:0078-semantic-decision-record-embedding
CREATE TABLE decision_record_embedding (
    decision_id UUID NOT NULL REFERENCES decision_record(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    commit_sha TEXT,
    mr_id UUID,
    author_kind TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    model_id TEXT NOT NULL,
    embedding vector(384) NOT NULL,
    PRIMARY KEY (decision_id, model_id)
);
CREATE INDEX decision_record_embedding_hnsw_cosine_idx
    ON decision_record_embedding USING hnsw (embedding vector_cosine_ops);
CREATE INDEX decision_record_embedding_repo_idx
    ON decision_record_embedding (repo_id, model_id);

--rollback DROP INDEX decision_record_embedding_repo_idx;
--rollback DROP INDEX decision_record_embedding_hnsw_cosine_idx;
--rollback DROP TABLE decision_record_embedding;
