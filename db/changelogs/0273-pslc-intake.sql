--liquibase formatted sql

-- PSLC task 1.1: a source-authenticated intake receipt doubles as the durable
-- work queue row, so accepting a retry cannot enqueue a second attempt.
--changeset ai-author:0273-pslc-intake
CREATE TABLE pslc_source (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organization(id),
    name TEXT NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 200),
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    allowed_stand BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE TABLE pslc_intake_item (
    id UUID PRIMARY KEY,
    organization_id UUID NOT NULL REFERENCES organization(id),
    source_id UUID NOT NULL REFERENCES pslc_source(id),
    external_event_id TEXT NOT NULL CHECK (length(btrim(external_event_id)) BETWEEN 1 AND 200),
    body_hash BYTEA NOT NULL CHECK (octet_length(body_hash) = 32),
    body JSONB NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'processing', 'done', 'rejected')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (organization_id, source_id, external_event_id)
);

CREATE INDEX pslc_intake_item_queue_idx ON pslc_intake_item (created_at, id) WHERE status = 'queued';

--rollback DROP TABLE pslc_intake_item;
--rollback DROP TABLE pslc_source;
