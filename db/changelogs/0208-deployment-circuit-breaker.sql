--liquibase formatted sql

--changeset ai-author:0208-deployment-circuit-breaker
-- ai-product-lifecycle-workbench REQ-PLW-017 (D17), 4.48: the shared circuit breaker of a model deployment. Its scope is the
-- catalog entity, like model_deployment_pause, so every version, task and role of the deployment shares one series. `generation`
-- moves each time the breaker opens or closes: a receipt of a request admitted under an older generation cannot change it.
CREATE TABLE model_deployment_breaker (
    deployment_catalog_entity_id UUID PRIMARY KEY REFERENCES catalog_entity(id),
    state TEXT NOT NULL DEFAULT 'closed' CHECK (state IN ('closed', 'open', 'half_open')),
    consecutive_failures INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    generation BIGINT NOT NULL DEFAULT 0,
    opened_at TIMESTAMPTZ,
    cooldown_until TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The receipt keeps the deployment version pinned on the Run (for audit) and the generation the request was admitted under.
ALTER TABLE deployment_token_usage_event
    ADD COLUMN deployment_version INTEGER,
    ADD COLUMN breaker_generation BIGINT NOT NULL DEFAULT 0;

ALTER TABLE model_deployment_pause DROP CONSTRAINT model_deployment_pause_limit_source_check;
ALTER TABLE model_deployment_pause ADD CONSTRAINT model_deployment_pause_limit_source_check
    CHECK (limit_source IN ('provider_header', 'provider_body', 'deployment_budget', 'circuit_breaker'));

--rollback DELETE FROM model_deployment_pause WHERE limit_source = 'circuit_breaker';
--rollback ALTER TABLE model_deployment_pause DROP CONSTRAINT model_deployment_pause_limit_source_check;
--rollback ALTER TABLE model_deployment_pause ADD CONSTRAINT model_deployment_pause_limit_source_check CHECK (limit_source IN ('provider_header', 'provider_body', 'deployment_budget'));
--rollback ALTER TABLE deployment_token_usage_event DROP COLUMN IF EXISTS breaker_generation, DROP COLUMN IF EXISTS deployment_version;
--rollback DROP TABLE IF EXISTS model_deployment_breaker;
