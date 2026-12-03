--liquibase formatted sql

--changeset ai-author:0190-registry-catalog
-- agent-images-and-run-journal 1.2 (REQ-ARI-006): a registry is an eighth kind of catalog entity. An organization may have any
-- number; the address, the credentials' secret ref, the discovery filters and the enabled flag live in the body, and an image
-- refers to its registry by slug.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check
    CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset', 'process', 'image', 'registry'));

--rollback ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset', 'process', 'image'));
