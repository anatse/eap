--liquibase formatted sql

--changeset ai-author:0140-catalog-role-admission
-- A deployment admitted to a role by a check on that role's own work
-- (`agent-authored-proposal`, REQ-AAP-008). Keyed by the hash of the verified
-- configuration, so editing the deployment (model, endpoint, profile) leaves the
-- old row behind and the deployment is no longer admitted.
CREATE TABLE catalog_role_admission (
    entity_id UUID NOT NULL REFERENCES catalog_entity(id) ON DELETE CASCADE,
    config_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('propose')),
    ok BOOLEAN NOT NULL,
    problems JSONB NOT NULL DEFAULT '[]'::jsonb,
    checked_by TEXT NOT NULL,
    checked_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (entity_id, config_hash, role)
);
