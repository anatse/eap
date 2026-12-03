--liquibase formatted sql

--changeset ai-author:0135-model-catalog-skillset
-- skill-sets (REQ-SKS-001): a named set of notes and tools for a model, as a sixth
-- kind of catalog entity, so it is versioned and audited like the others.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check
    CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset'));

--rollback ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment'));
