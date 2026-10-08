--liquibase formatted sql

--changeset ai-author:0188-agent-image-catalog
-- agent-images-and-run-journal 1.1 (REQ-ARI-001, REQ-ARI-004): an agent image is a seventh kind of catalog entity, versioned and
-- soft-deleted like the others, and each organization keeps the dictionary of stack tags an image may carry. The default is the
-- typical set; an administrator edits it per organization.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check
    CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset', 'process', 'image'));

ALTER TABLE organization ADD COLUMN stack_tags TEXT[] NOT NULL DEFAULT ARRAY[
    'rust', 'go', 'java', 'kotlin', 'python', 'node', 'typescript', 'react', 'vue', 'angular', 'spring', 'dotnet'
];

--rollback ALTER TABLE organization DROP COLUMN stack_tags;
--rollback ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset', 'process'));
