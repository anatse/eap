--liquibase formatted sql

-- Semantic search over code (design §26, task 8.7). `file_embedding` holds one vector per file and the model reads
-- only a file's first 512 tokens, so code deep inside a long file was out of its reach. A source file is cut into
-- windows of about 40 lines and each window has its own vector; `start_line`/`end_line` (1-based, inclusive) say
-- which lines it is, `preview` is its first line for a list of results. Identity is (repo, path, window number,
-- model); a changed file replaces all its windows, and `blob_oid` says which version they were cut from.
-- `is_test` marks a window of test code (a test file, or the part of a Rust file after `#[cfg(test)]`): a search
-- for the code that does something leaves tests out unless asked, because a test names the same things.

--changeset ai-author:0169-code-chunk-embedding
CREATE TABLE code_chunk_embedding (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    chunk_index INTEGER NOT NULL,
    blob_oid TEXT NOT NULL,
    model_id TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    preview TEXT NOT NULL DEFAULT '',
    is_test BOOLEAN NOT NULL DEFAULT false,
    embedding vector(384) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, path, chunk_index, model_id)
);

CREATE INDEX code_chunk_embedding_hnsw_cosine_idx
    ON code_chunk_embedding USING hnsw (embedding vector_cosine_ops);

--rollback DROP INDEX code_chunk_embedding_hnsw_cosine_idx;
--rollback DROP TABLE code_chunk_embedding;
