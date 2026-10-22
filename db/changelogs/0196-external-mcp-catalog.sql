--liquibase formatted sql

--changeset ai-author:0196-external-mcp-catalog
-- managed-agent-operability REQ-MAR-007: versioned, organization-owned external MCP connections.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check;
ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check
    CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset', 'process', 'image', 'registry', 'mcp_connection'));

DROP INDEX catalog_entity_non_deployment_kind_slug_key;
CREATE UNIQUE INDEX catalog_entity_non_deployment_kind_slug_key
    ON catalog_entity (kind, slug) WHERE kind NOT IN ('deployment', 'mcp_connection');
CREATE UNIQUE INDEX catalog_entity_mcp_connection_org_slug_key
    ON catalog_entity (org_id, slug) WHERE kind = 'mcp_connection';

--rollback DROP INDEX catalog_entity_mcp_connection_org_slug_key; DROP INDEX catalog_entity_non_deployment_kind_slug_key; CREATE UNIQUE INDEX catalog_entity_non_deployment_kind_slug_key ON catalog_entity (kind, slug) WHERE kind <> 'deployment';
--rollback ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_check; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_check CHECK (kind IN ('provider', 'deployment', 'runtime', 'profile', 'assignment', 'skillset', 'process', 'image', 'registry'));
