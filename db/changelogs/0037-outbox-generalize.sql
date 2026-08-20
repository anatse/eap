--liquibase formatted sql

-- NF-17 (`tasks/new_features_plan.md` §3.2): generalizes `outbox` from a
-- push-shaped table (`ref_name`/`old_oid`/`new_oid`, all `NOT NULL`) to
-- a real generic event outbox (`topic`/`event_key`/`payload`), so any
-- future domain event (`NF-18`'s MR-opened/review-submitted/check-run-
-- completed) gets the exact same transactional, at-least-once delivery
-- guarantee `RepositoryUpdated` has had since Phase FIX (PFIX-4) --
-- rather than a naive in-handler Kafka publish reintroducing the real
-- dual-write bug PFIX-4's own doc names (`apps/server/src/outbox.rs`'s
-- module doc, `hooks.rs`'s history).
--
-- The `(repo_id, id)` primary key and the `outbox_unsent_idx` partial
-- index are both untouched -- the §4.12 shard-key discipline
-- `0009-outbox-shard-key.sql` already established for this exact table
-- carries over unchanged, per this task's own DoD ("preserving the
-- shard key").
--
-- Existing rows (239 in the live dogfood database at the time this
-- migration was written, all already `sent_at`-marked -- confirmed live,
-- not assumed) are backfilled into the new shape rather than discarded:
-- a historical `RepositoryUpdated` row becomes exactly the JSON payload
-- `EventProducer::publish_repository_updated` would have serialized for
-- it, so a direct SQL inspection of old rows still shows real, correct
-- data.

--changeset ai-author:0037-outbox-generalize
ALTER TABLE outbox ADD COLUMN topic TEXT;
ALTER TABLE outbox ADD COLUMN event_key TEXT;
ALTER TABLE outbox ADD COLUMN payload JSONB;

UPDATE outbox SET
    topic = 'repository-updated',
    event_key = repo_id::text,
    payload = jsonb_build_object('repo', repo_id::text, 'ref', ref_name, 'old', old_oid, 'new', new_oid);

ALTER TABLE outbox ALTER COLUMN topic SET NOT NULL;
ALTER TABLE outbox ALTER COLUMN event_key SET NOT NULL;
ALTER TABLE outbox ALTER COLUMN payload SET NOT NULL;

ALTER TABLE outbox DROP COLUMN ref_name;
ALTER TABLE outbox DROP COLUMN old_oid;
ALTER TABLE outbox DROP COLUMN new_oid;

-- Rollback is lossy for any row this migration's own forward direction
-- never produces (anything whose `topic` isn't `repository-updated` --
-- real once NF-18 lands) -- an honest limit of generalizing a
-- previously-typed table, not an oversight: there is no `ref_name`/
-- `old_oid`/`new_oid` to restore for an event that was never push-shaped
-- to begin with.
--rollback ALTER TABLE outbox ADD COLUMN ref_name TEXT;
--rollback ALTER TABLE outbox ADD COLUMN old_oid TEXT;
--rollback ALTER TABLE outbox ADD COLUMN new_oid TEXT;
--rollback UPDATE outbox SET ref_name = payload->>'ref', old_oid = payload->>'old', new_oid = payload->>'new' WHERE topic = 'repository-updated';
--rollback ALTER TABLE outbox ALTER COLUMN ref_name SET NOT NULL;
--rollback ALTER TABLE outbox ALTER COLUMN old_oid SET NOT NULL;
--rollback ALTER TABLE outbox ALTER COLUMN new_oid SET NOT NULL;
--rollback ALTER TABLE outbox DROP COLUMN topic;
--rollback ALTER TABLE outbox DROP COLUMN event_key;
--rollback ALTER TABLE outbox DROP COLUMN payload;
