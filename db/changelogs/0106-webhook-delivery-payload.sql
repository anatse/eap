--liquibase formatted sql

-- `agent-task-orchestration` task 3.1 (design.md, Развилка 14, decided
-- with the user): full migration to a generic delivery shape. Rather
-- than growing another CHECK branch + nullable-column set per new
-- webhook event type (`review_requested`, `comment_posted`, ...),
-- `webhook_delivery` moves to one uniform shape for every event, past
-- and future: `event_type` (unchanged), `payload JSONB` (the delivered
-- bytes themselves), `dedup_key TEXT` (whatever string that event type's
-- own code derives as its natural key, replacing the two hand-rolled
-- column tuples below).
--
-- `dedup_key` is a plain colon-joined string per event_type, not meant
-- to be parsed back -- only compared for equality within one
-- (webhook_config_id, event_type) pair. Safe as a join even though
-- `occurred_at`'s own RFC3339 rendering itself contains ':': a git ref
-- name cannot contain ':' (git-check-ref-format), and
-- old_oid/new_oid/old_status/new_status/agent_task_id are colon-free by
-- construction, so no two distinct (fields) tuples can collide after
-- joining, whatever occurred_at itself looks like.
--
-- Named trap this removes rather than inherits, in one direction only:
-- `redeliver_delivery` used to refuse every `task_status_changed` row
-- outright, because the original payload was never stored -- only the
-- four columns that identified *which* transition it was. Storing the
-- real payload removes that restriction for every *new* delivery
-- (`deliver_task_status` now stores the full raw event, same as
-- `deliver_push` always effectively did). It does NOT remove the
-- restriction for `task_status_changed` rows that already existed
-- before this migration: their payload is backfilled from those same
-- four columns alone, which is not the original event -- title,
-- repo_id, claimed_by, skill_tags and the OpenSpec linkage were never
-- captured and cannot be recovered. Fabricating those fields to make an
-- old row "redeliverable" would reproduce exactly the problem the
-- original design refused ("a payload missing real fields is worse than
-- a named, honest 400" -- see the pre-migration doc on
-- `redeliver_delivery`). So a backfilled row's payload carries
-- `_reconstructed: true`, and `redeliver_delivery` (application code)
-- refuses those specifically, by that marker, not by age or event_type.
--
-- Push rows lose nothing in the backfill: `repo`/`ref_name`/`old_oid`/
-- `new_oid` were always the event's entire real content
-- (`events::RepositoryUpdated`'s own fields, verbatim), so their
-- reconstructed payload is byte-for-byte what was actually delivered --
-- no `_reconstructed` marker needed, and none is added.

--changeset ai-author:0106-webhook-delivery-payload
ALTER TABLE webhook_delivery ADD COLUMN payload JSONB;
ALTER TABLE webhook_delivery ADD COLUMN dedup_key TEXT;

UPDATE webhook_delivery SET
    payload = jsonb_build_object('repo', repo, 'ref', ref_name, 'old', old_oid, 'new', new_oid),
    dedup_key = ref_name || ':' || old_oid || ':' || new_oid
WHERE event_type = 'push';

UPDATE webhook_delivery SET
    payload = jsonb_build_object(
        'task_id', agent_task_id, 'old_status', old_status, 'new_status', new_status, 'occurred_at', occurred_at,
        '_reconstructed', true
    ),
    dedup_key = agent_task_id::text || ':' || old_status || ':' || new_status || ':' || occurred_at::text
WHERE event_type = 'task_status_changed';

ALTER TABLE webhook_delivery ALTER COLUMN payload SET NOT NULL;
ALTER TABLE webhook_delivery ALTER COLUMN dedup_key SET NOT NULL;

ALTER TABLE webhook_delivery DROP CONSTRAINT webhook_delivery_event_shape_chk;
DROP INDEX webhook_delivery_task_status_uq;
ALTER TABLE webhook_delivery DROP CONSTRAINT webhook_delivery_webhook_config_id_repo_ref_name_old_oid_ne_key;

ALTER TABLE webhook_delivery
    DROP COLUMN repo, DROP COLUMN ref_name, DROP COLUMN old_oid, DROP COLUMN new_oid,
    DROP COLUMN agent_task_id, DROP COLUMN old_status, DROP COLUMN new_status, DROP COLUMN occurred_at;

CREATE UNIQUE INDEX webhook_delivery_dedup_uq ON webhook_delivery (webhook_config_id, event_type, dedup_key);

--rollback DROP INDEX webhook_delivery_dedup_uq;
--rollback ALTER TABLE webhook_delivery ADD COLUMN repo TEXT, ADD COLUMN ref_name TEXT, ADD COLUMN old_oid TEXT, ADD COLUMN new_oid TEXT, ADD COLUMN agent_task_id UUID REFERENCES agent_task(id) ON DELETE CASCADE, ADD COLUMN old_status TEXT, ADD COLUMN new_status TEXT, ADD COLUMN occurred_at TIMESTAMPTZ;
--rollback UPDATE webhook_delivery SET repo = payload->>'repo', ref_name = payload->>'ref', old_oid = payload->>'old', new_oid = payload->>'new' WHERE event_type = 'push';
--rollback UPDATE webhook_delivery SET agent_task_id = (payload->>'task_id')::uuid, old_status = payload->>'old_status', new_status = payload->>'new_status', occurred_at = (payload->>'occurred_at')::timestamptz WHERE event_type = 'task_status_changed';
--rollback ALTER TABLE webhook_delivery ADD CONSTRAINT webhook_delivery_webhook_config_id_repo_ref_name_old_oid_ne_key UNIQUE (webhook_config_id, repo, ref_name, old_oid, new_oid);
--rollback CREATE UNIQUE INDEX webhook_delivery_task_status_uq ON webhook_delivery (webhook_config_id, agent_task_id, old_status, new_status, occurred_at) WHERE event_type = 'task_status_changed';
--rollback ALTER TABLE webhook_delivery ADD CONSTRAINT webhook_delivery_event_shape_chk CHECK ((event_type = 'push' AND repo IS NOT NULL AND ref_name IS NOT NULL AND old_oid IS NOT NULL AND new_oid IS NOT NULL AND agent_task_id IS NULL AND old_status IS NULL AND new_status IS NULL AND occurred_at IS NULL) OR (event_type = 'task_status_changed' AND repo IS NULL AND ref_name IS NULL AND old_oid IS NULL AND new_oid IS NULL AND agent_task_id IS NOT NULL AND old_status IS NOT NULL AND new_status IS NOT NULL AND occurred_at IS NOT NULL));
--rollback ALTER TABLE webhook_delivery ALTER COLUMN dedup_key DROP NOT NULL;
--rollback ALTER TABLE webhook_delivery ALTER COLUMN payload DROP NOT NULL;
--rollback ALTER TABLE webhook_delivery DROP COLUMN dedup_key;
--rollback ALTER TABLE webhook_delivery DROP COLUMN payload;
