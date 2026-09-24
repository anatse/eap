--liquibase formatted sql

--changeset ai-author:0129-model-catalog
-- model-provider-admin (REQ-MPA-001): providers, model deployments and
-- runtimes as versioned platform entities. An entity is a stable identity
-- (org + kind + slug); every change to it -- including enabling and disabling
-- -- is a new immutable version, so a run can stay pinned to the version it
-- started on and renaming or editing never rewrites history.
CREATE TABLE catalog_entity (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    org_id UUID NOT NULL REFERENCES organization(id),
    kind TEXT NOT NULL CHECK (kind IN ('provider', 'deployment', 'runtime')),
    slug TEXT NOT NULL CHECK (slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'),
    current_version INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (org_id, kind, slug)
);

CREATE TABLE catalog_entity_version (
    entity_id UUID NOT NULL REFERENCES catalog_entity(id),
    version INTEGER NOT NULL CHECK (version >= 1),
    body JSONB NOT NULL,
    changed_by TEXT NOT NULL,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (entity_id, version)
);

-- One monotonically increasing number for the whole catalog: the controller's
-- ETag. It moves on every write, in the same transaction as the write.
CREATE TABLE catalog_revision (
    id SMALLINT NOT NULL PRIMARY KEY CHECK (id = 1),
    revision BIGINT NOT NULL
);
INSERT INTO catalog_revision (id, revision) VALUES (1, 0);

--rollback DROP TABLE catalog_revision; DROP TABLE catalog_entity_version; DROP TABLE catalog_entity;
