--liquibase formatted sql

-- REQ-RMR-010: push work is durable and coalesced. A `generation` counter lets a
-- worker tell "the event I was pushing for" from "a newer event arrived during
-- that push": only an unchanged generation lets the completion clear the work.
--changeset ai-author:0246-mirror-push-work-generation
ALTER TABLE mirror_sync_work ADD COLUMN generation BIGINT NOT NULL DEFAULT 0;

CREATE INDEX mirror_sync_work_push_due_idx
    ON mirror_sync_work (due_at, lease_until)
    WHERE direction = 'push';

--rollback DROP INDEX mirror_sync_work_push_due_idx;
--rollback ALTER TABLE mirror_sync_work DROP COLUMN generation;
