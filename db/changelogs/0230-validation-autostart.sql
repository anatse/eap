--liquibase formatted sql

--changeset ai-author:0230-validation-autostart
CREATE TABLE validation_autostart (
    repo_id UUID PRIMARY KEY REFERENCES repository(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL,
    image TEXT,
    updated_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT validation_autostart_enabled_has_image CHECK (NOT enabled OR (image IS NOT NULL AND length(btrim(image)) > 0))
);

--rollback DROP TABLE validation_autostart;
