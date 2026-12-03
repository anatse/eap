--liquibase formatted sql

--changeset ai-author:0175-model-deployment-pause
-- model-limit-continuation 4.1 (REQ-ACI-028): a model provider's failure that named its reset time pauses the whole
-- deployment until then, so the other intents on the same deployment do not each meet the same limit. The intent
-- records its deployment when it is reserved, so the lease can refuse it before it is claimed.
CREATE TABLE model_deployment_pause (
    deployment_catalog_entity_id UUID PRIMARY KEY,
    paused_until TIMESTAMPTZ NOT NULL,
    limit_source TEXT NOT NULL CHECK (limit_source IN ('provider_header', 'provider_body', 'deployment_budget')),
    set_by_run_id UUID REFERENCES agent_run(id) ON DELETE SET NULL,
    lifted_by TEXT,
    lifted_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE managed_job_intent
    ADD COLUMN IF NOT EXISTS deployment_catalog_entity_id UUID;

--rollback ALTER TABLE managed_job_intent DROP COLUMN IF EXISTS deployment_catalog_entity_id;
--rollback DROP TABLE IF EXISTS model_deployment_pause;
