--liquibase formatted sql

-- GPT-10a / OpenSpec semantic-file-search: semantic retrieval over the
-- current text files of a repository. Commit embeddings remain in their
-- own table because their identity is (repo, commit, model); file content
-- changes independently and needs a path/blob identity.

--changeset ai-author:0074-semantic-file-embedding
CREATE TABLE file_embedding (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    blob_oid TEXT NOT NULL,
    model_id TEXT NOT NULL,
    embedding vector(384) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, path, model_id)
);

CREATE INDEX file_embedding_hnsw_cosine_idx
    ON file_embedding USING hnsw (embedding vector_cosine_ops);

--rollback DROP INDEX file_embedding_hnsw_cosine_idx;
--rollback DROP TABLE file_embedding;
