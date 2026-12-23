--liquibase formatted sql

-- AI-PSLC demo task 2.1: bind an accepted signal to the allowed stand object,
-- current show, regulation version and one initial attempt; excluded replays
-- keep a visible reason without opening the repair route.
--changeset ai-author:0281-pslc-demo-work-items
CREATE TABLE pslc_demo_stand (
    stand_id TEXT PRIMARY KEY,
    environment TEXT NOT NULL,
    object_id TEXT NOT NULL,
    current_show_id TEXT NOT NULL,
    build_id TEXT NOT NULL,
    failing BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE pslc_demo_route (
    event_class TEXT NOT NULL,
    environment TEXT NOT NULL,
    regulation_key TEXT NOT NULL,
    execution_project_id UUID NOT NULL,
    context_ttl_seconds BIGINT NOT NULL DEFAULT 3600,
    PRIMARY KEY (event_class, environment)
);

CREATE TABLE pslc_work_item (
    id UUID PRIMARY KEY REFERENCES pslc_intake_item(id) ON DELETE CASCADE,
    organization_id UUID NOT NULL,
    source_id UUID NOT NULL,
    source_name TEXT NOT NULL,
    external_event_id TEXT NOT NULL,
    schema_version TEXT NOT NULL,
    event_class TEXT NOT NULL,
    occurred_at TEXT NOT NULL,
    environment TEXT NOT NULL,
    object_id TEXT NOT NULL,
    stand_id TEXT NOT NULL,
    show_id TEXT NOT NULL,
    build_id TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('live', 'replay')),
    provenance JSONB NOT NULL,
    source_refs JSONB NOT NULL,
    origin_ref TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('bound', 'excluded')),
    exclusion_reason TEXT,
    regulation_key TEXT,
    regulation_version BIGINT,
    workflow_instance_id UUID,
    initial_attempt_id UUID,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

--rollback DROP TABLE pslc_work_item;
--rollback DROP TABLE pslc_demo_route;
--rollback DROP TABLE pslc_demo_stand;
