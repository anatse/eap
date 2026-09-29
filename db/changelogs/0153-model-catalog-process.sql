--liquibase formatted sql

--changeset ai-author:0153-model-catalog-process
-- agent-coding-iteration (REQ-ACI-018): process-definition, a seventh kind of
-- catalog entity, so the coding role's stage sequence is versioned and
-- audited like a skill set, not baked into controller code.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check
    CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset', 'process'));

--rollback ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset'));
