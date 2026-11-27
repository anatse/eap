--liquibase formatted sql

--changeset ai-author:0235-dyn-system-param
-- Deployment-wide dynamic parameters that an operator changes at runtime. One row per key; the value
-- is JSONB so a parameter can be a number, a flag or a small object. Readers read the row on every
-- use (metadata::DynSystemParams), so a change takes effect without a restart. The code fallback for
-- an absent key is the caller's default, never a silent zero.
CREATE TABLE dyn_system_param (
    key        TEXT PRIMARY KEY,
    value      JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by TEXT
);

INSERT INTO dyn_system_param (key, value, updated_by) VALUES
    ('validation.concurrent.operator_max_active', '1'::jsonb, 'migration'),
    ('validation.concurrent.automatic_max_active', '3'::jsonb, 'migration')
ON CONFLICT (key) DO NOTHING;

--rollback DROP TABLE dyn_system_param;
