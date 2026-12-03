--liquibase formatted sql

-- GPT-10b / OpenSpec semantic-mr-search. Merge Requests are mutable
-- metadata, so they need a source identity separate from file and commit
-- embeddings. `source_sha` identifies the branch revision represented by
-- the indexed proposal.

--changeset ai-author:0075-semantic-merge-request-embedding
CREATE TABLE merge_request_embedding (
    mr_id UUID NOT NULL REFERENCES merge_request(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    source_sha TEXT,
    model_id TEXT NOT NULL,
    embedding vector(384) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (mr_id, model_id)
);

CREATE INDEX merge_request_embedding_hnsw_cosine_idx
    ON merge_request_embedding USING hnsw (embedding vector_cosine_ops);

CREATE INDEX merge_request_embedding_repo_idx
    ON merge_request_embedding (repo_id, model_id);

--rollback DROP INDEX merge_request_embedding_repo_idx;
--rollback DROP INDEX merge_request_embedding_hnsw_cosine_idx;
--rollback DROP TABLE merge_request_embedding;
