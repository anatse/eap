--liquibase formatted sql

-- Phase FIX (PFIX-4, fixes Finding 3): transactional outbox for
-- RepositoryUpdated. The old path published to Kafka synchronously from
-- inside the post-receive HTTP callback -- a dual write with no outbox,
-- at-most-once (a Redpanda hiccup or a multi-ref push failing partway
-- through meant some ref updates never got an event, silently). Rows
-- here are written durably, in the same Postgres transaction as every
-- other ref update from one push (all-or-none), then drained to Kafka by
-- a separate relay -- at-least-once from here on, and no silent partial
-- push. See tasks/phase-fix-context.md, Finding 3.

--changeset ai-author:0003-outbox
CREATE TABLE outbox (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL,
    ref_name TEXT NOT NULL,
    old_oid TEXT NOT NULL,
    new_oid TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at TIMESTAMPTZ NULL
);

-- The relay's hot query: unsent rows, oldest first. Partial index keeps
-- it small regardless of how many already-sent rows accumulate.
CREATE INDEX outbox_unsent_idx ON outbox (created_at) WHERE sent_at IS NULL;

--rollback DROP TABLE outbox;
