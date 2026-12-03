--liquibase formatted sql

-- Phase 8, 8e-7 (`tasks/architecture-model-8e-correction.md` §5.1).
-- An `l2` finding today cannot say *which config key* produced the
-- edge -- plan §10.1 explicitly permits naming the key (never its
-- value), so `config_key` here is finding-text material, the same role
-- `l2.rs`'s corrected `ConfigReference.config_key` field (§5.2) carries
-- it into. `resolved` carries `8e-6`'s own honest "we could not resolve
-- this template reference" rather than silently treating an unresolved
-- `${...}` as if it were a real, matchable address.

--changeset ai-author:0055-deployment-reference-source-and-resolved
ALTER TABLE deployment_reference ADD COLUMN source_id UUID REFERENCES environment_source(id) ON DELETE SET NULL;
ALTER TABLE deployment_reference ADD COLUMN config_key TEXT;
ALTER TABLE deployment_reference ADD COLUMN resolved BOOLEAN NOT NULL DEFAULT true;

--rollback ALTER TABLE deployment_reference DROP COLUMN source_id;
--rollback ALTER TABLE deployment_reference DROP COLUMN config_key;
--rollback ALTER TABLE deployment_reference DROP COLUMN resolved;
