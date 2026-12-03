--liquibase formatted sql

--changeset ai-author:0134-model-catalog-assignment
-- model-provider-admin (REQ-MPA-006): who may use a worker profile -- an
-- organization or one repository -- allow or deny, as a fifth kind of catalog
-- entity, so it is versioned and audited like the others.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check
    CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment'));

--rollback ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile'));
