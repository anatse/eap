--liquibase formatted sql

-- NF-3 (`tasks/new_features_plan.md`, `ARCHITECTURE.md` §4.13's Semantic
-- Index): `commit_embedding` (0028) never recorded which model produced
-- a given row -- `ARCHITECTURE.md`'s own trait sketch already named
-- `model_id` as recorded "alongside every vector" and `DELIVERY_PLAN.md`
-- names it as a Phase 7 exit criterion, neither ever built. Without it,
-- swapping the embedding model (NF-38, e.g. for real multilingual/
-- Russian-language coverage) is undocumented and unreproducible: a row
-- written before this column existed has no way to say which model's
-- vector space it lives in.
--
-- Spiked before this migration was written, as this task's own DoD
-- requires (NF-38's spike, `tasks/new_features_plan.md`): a real,
-- multilingual, Russian-covering candidate (`intfloat/multilingual-e5-small`
-- via `fastembed`) happens to share today's exact 384-dimension output,
-- so `embedding vector(384)` does not need to change here. This is a
-- real, checked fact for *that* candidate, not a guarantee for every
-- future model choice -- a model with a different dimension would need
-- a second column/index, a real, separate, later cost, not silently
-- assumed away.

--changeset ai-author:0031-commit-embedding-model-id
-- A truthful backfill, not a guess: `BAAI/bge-small-en-v1.5` is the only
-- model that has ever written a row to this table (`crates/intelligence`'s
-- own `FastEmbedEmbedder`, the sole `Embedder` implementation to date).
ALTER TABLE commit_embedding ADD COLUMN model_id TEXT NOT NULL DEFAULT 'BAAI/bge-small-en-v1.5';

--rollback ALTER TABLE commit_embedding DROP COLUMN model_id;

--changeset ai-author:0031-commit-embedding-model-id-pk
-- The primary key widens to include `model_id` so two models' vectors
-- for the same (repo_id, sha) can coexist during a re-embed -- without
-- this, swapping models means either destroying the old embeddings
-- before the new ones exist (no safe rollback window) or an `ON
-- CONFLICT` silently overwriting one model's vector with another's
-- under the same key.
ALTER TABLE commit_embedding DROP CONSTRAINT commit_embedding_pkey;
ALTER TABLE commit_embedding ADD PRIMARY KEY (repo_id, sha, model_id);

--rollback ALTER TABLE commit_embedding DROP CONSTRAINT commit_embedding_pkey;
--rollback ALTER TABLE commit_embedding ADD PRIMARY KEY (repo_id, sha);

-- The HNSW index stays as-is, deliberately: it indexes `embedding`
-- alone, not `(embedding, model_id)` -- pgvector's HNSW does not support
-- a composite/filtered index over an equality column the way a btree
-- would. A `WHERE model_id = $1` clause is therefore a post-filter over
-- the ANN scan, not an index-level restriction -- correct and cheap at
-- today's corpus size (a handful of models, thousands of commits per
-- repo), and worth revisiting only if/when the corpus or model count
-- grows enough for that post-filter to matter.
