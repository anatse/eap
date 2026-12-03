--liquibase formatted sql

-- Phase FIX (PFIX-3, fixes Finding 1): the REF read-model.
--
-- NOT the CAS boundary. While transport rides the git binary (ARCHITECTURE.md
-- §6), receive-pack performs the ref compare-and-swap itself, on disk, before
-- our code is consulted -- the earlier design claimed Postgres did this and no
-- code ever backed that claim. This table mirrors the committed result of every
-- ref transaction (fed by a reference-transaction hook, git >= 2.28) so §4.4/§4.8
-- have queryable ref state; write serialisation across nodes is a separate
-- concern, handled by the per-repo write lease (PFIX-7).
--
-- Lead-keyed by repo_id per §4.12's shard-key rule: nothing hot is keyed only by
-- a global surrogate. (repo_id, name) is the natural key -- a ref name is unique
-- within its repository -- so it is the primary key directly, no surrogate id.
--
-- Deliberately NO foreign key to repository(id): this is fed by a git hook on the
-- push path, and a mirror write must never fail because of ordering against the
-- metadata row. Orphan rows are a reconciliation concern, not an integrity one --
-- the whole table is rebuildable from `git for-each-ref`.

--changeset ai-author:0004-ref-read-model
CREATE TABLE ref (
    repo_id UUID NOT NULL,
    name TEXT NOT NULL,
    target_oid TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, name)
);

--rollback DROP TABLE ref;
