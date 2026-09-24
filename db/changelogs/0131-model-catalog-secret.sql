--liquibase formatted sql

--changeset ai-author:0131-model-catalog-secret
-- model-provider-admin (REQ-MPA-003): a provider's API key is entered once and
-- kept in the platform SecretStore; this registry holds only the name, the
-- version and the opaque SecretStore id. No API returns the id or the value.
CREATE TABLE catalog_secret (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    org_id UUID NOT NULL REFERENCES organization(id),
    name TEXT NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9-]{0,62}$'),
    secret_id UUID NOT NULL REFERENCES secret(id) ON DELETE RESTRICT,
    version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
    created_by TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (org_id, name)
);

--rollback DROP TABLE catalog_secret;
