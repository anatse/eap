--liquibase formatted sql

--changeset ai-author:0161-model-deployment-entity-identity
-- Deployment slugs are compatibility names within an organization. The stable
-- catalog UUID is the identity used by durable runs and budget ledgers.
ALTER TABLE catalog_entity DROP CONSTRAINT catalog_entity_kind_slug_key;
-- Keep platform-wide names for non-deployment catalog kinds; deployments are
-- resolved inside the owning organization and may reuse compatibility slugs.
CREATE UNIQUE INDEX catalog_entity_non_deployment_kind_slug_key
    ON catalog_entity (kind, slug) WHERE kind <> 'deployment';
CREATE UNIQUE INDEX catalog_entity_deployment_org_slug_key
    ON catalog_entity (org_id, slug) WHERE kind = 'deployment';

ALTER TABLE agent_run ADD COLUMN deployment_catalog_entity_id UUID;
ALTER TABLE agent_run
    ADD CONSTRAINT agent_run_deployment_catalog_entity_fk
    FOREIGN KEY (deployment_catalog_entity_id) REFERENCES catalog_entity(id);

UPDATE agent_run ar
SET deployment_catalog_entity_id = ce.id
FROM repository r, catalog_entity ce
WHERE r.id = ar.repo_id
  AND ce.org_id = r.org_id
  AND ce.kind = 'deployment'
  AND ce.slug = ar.deployment_id
  AND ar.deployment_id IS NOT NULL;

CREATE INDEX agent_run_deployment_entity_idx
    ON agent_run (deployment_catalog_entity_id, created_at DESC)
    WHERE deployment_catalog_entity_id IS NOT NULL;

--rollback DROP INDEX agent_run_deployment_entity_idx;
--rollback ALTER TABLE agent_run DROP CONSTRAINT agent_run_deployment_catalog_entity_fk, DROP COLUMN deployment_catalog_entity_id;
--rollback DROP INDEX catalog_entity_deployment_org_slug_key; DROP INDEX catalog_entity_non_deployment_kind_slug_key; ALTER TABLE catalog_entity ADD CONSTRAINT catalog_entity_kind_slug_key UNIQUE (kind, slug);
