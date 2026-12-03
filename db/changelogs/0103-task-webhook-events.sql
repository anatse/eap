--liquibase formatted sql

-- task-webhooks (REQ-TWH-001..002): a webhook subscribes to which events
-- it wants, and `webhook_delivery` learns a second event shape.
--
-- `webhook_config.events` defaults to `{push}` so every webhook registered
-- before this change keeps receiving exactly what it always has --
-- opting into `task_status_changed` is an explicit choice, never implicit.
--
-- `webhook_delivery`'s existing natural key (`webhook_config_id, repo,
-- ref_name, old_oid, new_oid`) is git-push-shaped; a task has none of
-- `ref_name`/`old_oid`/`new_oid`. Rather than replace that key, this
-- relaxes the four push columns to nullable, adds four task-shaped
-- columns (also nullable), and gives `task_status_changed` rows their own
-- partial unique index -- the original UNIQUE constraint already ignores
-- rows where those columns are NULL (Postgres never treats NULL as equal
-- to NULL under UNIQUE), so it keeps working for push rows unmodified.
-- `webhook_delivery_event_shape_chk` keeps the two shapes from mixing.

--changeset ai-author:0103-webhook-config-events
ALTER TABLE webhook_config ADD COLUMN events TEXT[] NOT NULL DEFAULT '{push}';
ALTER TABLE webhook_config ADD CONSTRAINT webhook_config_events_valid_chk
    CHECK (events <@ ARRAY['push', 'task_status_changed']::TEXT[]);

--rollback ALTER TABLE webhook_config DROP CONSTRAINT webhook_config_events_valid_chk;
--rollback ALTER TABLE webhook_config DROP COLUMN events;

--changeset ai-author:0103-webhook-delivery-task-status-shape
ALTER TABLE webhook_delivery
    ALTER COLUMN repo DROP NOT NULL,
    ALTER COLUMN ref_name DROP NOT NULL,
    ALTER COLUMN old_oid DROP NOT NULL,
    ALTER COLUMN new_oid DROP NOT NULL,
    ADD COLUMN event_type TEXT NOT NULL DEFAULT 'push',
    ADD COLUMN agent_task_id UUID REFERENCES agent_task(id) ON DELETE CASCADE,
    ADD COLUMN old_status TEXT,
    ADD COLUMN new_status TEXT,
    ADD COLUMN occurred_at TIMESTAMPTZ;

ALTER TABLE webhook_delivery ADD CONSTRAINT webhook_delivery_event_shape_chk CHECK (
    (event_type = 'push'
        AND repo IS NOT NULL AND ref_name IS NOT NULL AND old_oid IS NOT NULL AND new_oid IS NOT NULL
        AND agent_task_id IS NULL AND old_status IS NULL AND new_status IS NULL AND occurred_at IS NULL)
    OR
    (event_type = 'task_status_changed'
        AND repo IS NULL AND ref_name IS NULL AND old_oid IS NULL AND new_oid IS NULL
        AND agent_task_id IS NOT NULL AND old_status IS NOT NULL AND new_status IS NOT NULL AND occurred_at IS NOT NULL)
);

CREATE UNIQUE INDEX webhook_delivery_task_status_uq ON webhook_delivery (webhook_config_id, agent_task_id, old_status, new_status, occurred_at)
    WHERE event_type = 'task_status_changed';

--rollback DROP INDEX webhook_delivery_task_status_uq;
--rollback ALTER TABLE webhook_delivery DROP CONSTRAINT webhook_delivery_event_shape_chk;
--rollback ALTER TABLE webhook_delivery DROP COLUMN occurred_at, DROP COLUMN new_status, DROP COLUMN old_status, DROP COLUMN agent_task_id, DROP COLUMN event_type;
--rollback ALTER TABLE webhook_delivery ALTER COLUMN new_oid SET NOT NULL, ALTER COLUMN old_oid SET NOT NULL, ALTER COLUMN ref_name SET NOT NULL, ALTER COLUMN repo SET NOT NULL;
