--liquibase formatted sql

--changeset ai-author:0130-model-catalog-global-slugs
-- The catalog is served to the controller as one document whose identifiers
-- (deployment and profile ids, provider names) are global, so a slug is unique
-- per kind across the platform, not per organization: two organizations
-- publishing a deployment called "qwen" would be indistinguishable to it. The
-- organization stays the owner, i.e. who may edit. Profiles (image, limits,
-- isolation) join providers, deployments and runtimes as a fourth kind.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check
    CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile'));
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_org_id_kind_slug_key;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_slug_key UNIQUE (kind, slug);

--rollback ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_slug_key; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_org_id_kind_slug_key UNIQUE (org_id, kind, slug); ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check CHECK (kind IN ('provider', 'deployment', 'runtime'));
