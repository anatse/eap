--liquibase formatted sql

--changeset ai-author:0217-provider-usage-receipt
ALTER TABLE deployment_token_usage_event ADD COLUMN provider_usage JSONB;

--rollback ALTER TABLE deployment_token_usage_event DROP COLUMN provider_usage;
