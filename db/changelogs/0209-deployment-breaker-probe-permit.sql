--liquibase formatted sql

--changeset ai-author:0209-deployment-breaker-probe-permit
-- ai-product-lifecycle-workbench REQ-PLW-017 (D17), 4.48: after the cooldown the breaker lets exactly one request through, the probe.
-- The permit is the request key of that request plus its expiry, tied to the current generation: a lost probe is fenced by the
-- expiry, and the answer of any other request, or of an older permit, cannot close or re-open the breaker.
ALTER TABLE model_deployment_breaker
    ADD COLUMN probe_request_key TEXT,
    ADD COLUMN probe_expires_at TIMESTAMPTZ,
    ADD COLUMN probe_run_id UUID,
    ADD CONSTRAINT model_deployment_breaker_probe_pair CHECK ((probe_request_key IS NULL) = (probe_expires_at IS NULL));

--rollback ALTER TABLE model_deployment_breaker DROP CONSTRAINT model_deployment_breaker_probe_pair, DROP COLUMN probe_run_id, DROP COLUMN probe_expires_at, DROP COLUMN probe_request_key;
