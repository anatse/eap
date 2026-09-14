--liquibase formatted sql

-- `agent-task-orchestration` task 3.2. Adding `review_requested` as a
-- subscribable event ran into the same growth problem task 3.1 already
-- named and fixed for `webhook_delivery`'s own shape
-- (design.md, Развилка 14): `webhook_config_events_valid_chk` is a
-- hardcoded allowlist that would need its own migration for this event,
-- and again for `comment_posted` (task 3.3), and again for whatever
-- comes after. Rather than repeat that pattern one column-constraint at
-- a time, this drops the DB-level CHECK entirely: `KNOWN_EVENTS`
-- (`apps/server/src/webhooks.rs`) is already the real source of truth
-- an unrecognized name is checked against (`validate_events`, called
-- from both `create_webhook` and `patch_webhook`, REQ-TWH-001) -- the
-- CHECK was always a second, redundant enforcement of the same list,
-- one now-dropped release behind the code it duplicated. A future event
-- type becomes a one-line addition to `KNOWN_EVENTS`, no migration.

--changeset ai-author:0107-webhook-config-events-open
ALTER TABLE webhook_config DROP CONSTRAINT webhook_config_events_valid_chk;

--rollback ALTER TABLE webhook_config ADD CONSTRAINT webhook_config_events_valid_chk CHECK (events <@ ARRAY['push', 'task_status_changed', 'review_requested']::TEXT[]);
