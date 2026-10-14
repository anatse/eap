--liquibase formatted sql

--changeset ai-author:0206-managed-model-request-outcomes
ALTER TABLE deployment_token_usage_event
    ADD COLUMN request_outcome TEXT NOT NULL DEFAULT 'unknown',
    ADD CONSTRAINT deployment_token_usage_request_outcome
        CHECK (request_outcome IN ('success', 'transient_failure', 'permanent_failure', 'unknown'));

--rollback ALTER TABLE deployment_token_usage_event DROP CONSTRAINT deployment_token_usage_request_outcome, DROP COLUMN request_outcome;
