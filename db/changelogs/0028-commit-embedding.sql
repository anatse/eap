--liquibase formatted sql

-- Phase 7 (7C, `ARCHITECTURE.md` §4.13's Semantic Index -- "Embedder +
-- VectorIndex traits; pgvector reuses Postgres"). Provider decided
-- directly with the user (2026-08-16): a local ONNX model via `fastembed`
-- (`BAAI/bge-small-en-v1.5`, 384 dimensions), not an external API key --
-- no network call, no per-query cost, works offline once the model is
-- cached on first run.
--
-- Embeds commit messages, the same real, already-existing corpus P3-5's
-- own tantivy commit-search index (`ARCHITECTURE.md` §3) already indexes
-- for full-text -- this is that same corpus's semantic/similarity
-- counterpart, not a new kind of data. `commit_embedding` is owned
-- directly by `crates/intelligence` via raw `sqlx`, the same
-- "domain-specific table owned by its first real caller" convention
-- `code_symbol_occurrence` (7B) and `decision_record` (7D) already use.
--
-- The `vector` extension itself needs the `postgres:17` image swapped to
-- `pgvector/pgvector:pg17` -- already done as part of this phase's own
-- dev-stack migration (see `k8s/dev-stack/postgres.yaml` and
-- `docker-compose.yml`).

--changeset ai-author:0028-vector-extension
CREATE EXTENSION IF NOT EXISTS vector;

--rollback DROP EXTENSION IF EXISTS vector;

--changeset ai-author:0028-commit-embedding-table
CREATE TABLE commit_embedding (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    sha TEXT NOT NULL,
    -- 384 = BAAI/bge-small-en-v1.5's real, fixed output dimension --
    -- pinned to the actual model in use, not left open, since a `vector`
    -- column's dimension is part of its type and every row must match.
    embedding vector(384) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, sha)
);

-- HNSW over cosine distance -- pgvector's own current recommendation for
-- approximate nearest-neighbor search over normalized sentence
-- embeddings (`bge-small`'s own real output is not pre-normalized, so
-- `vector_cosine_ops` -- not `vector_l2_ops` -- is the correct choice
-- here, not just the popular default).
CREATE INDEX commit_embedding_hnsw_cosine_idx ON commit_embedding USING hnsw (embedding vector_cosine_ops);

--rollback DROP TABLE commit_embedding;
