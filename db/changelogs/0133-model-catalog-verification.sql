--liquibase formatted sql

--changeset ai-author:0133-model-catalog-verification
-- model-provider-admin (REQ-MPA-005): the result of asking a deployment to do
-- what an agent needs. Keyed to a hash of everything the probe depends on (model,
-- compatibility profile, the provider's URL and credential reference), not to a
-- version number: enabling or disabling does not change what was verified, while
-- editing the model or the URL does, and then the old result no longer applies.
-- A row with accepted_by set is an administrator's recorded decision to enable
-- despite a failed or missing check.
CREATE TABLE catalog_verification (
    entity_id UUID NOT NULL REFERENCES catalog_entity(id),
    config_hash TEXT NOT NULL,
    ok BOOLEAN NOT NULL,
    checks JSONB NOT NULL,
    checked_by TEXT NOT NULL,
    checked_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    accepted_by TEXT NULL,
    accepted_reason TEXT NULL,
    PRIMARY KEY (entity_id, config_hash)
);

--rollback DROP TABLE catalog_verification;
