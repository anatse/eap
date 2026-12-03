--liquibase formatted sql

--changeset ai-author:0167-model-verification-usage
ALTER TABLE catalog_verification ADD COLUMN usage_confirmed BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE catalog_verification ADD COLUMN input_tokens BIGINT CHECK (input_tokens >= 0);
ALTER TABLE catalog_verification ADD COLUMN output_tokens BIGINT CHECK (output_tokens >= 0);

--rollback ALTER TABLE catalog_verification DROP COLUMN output_tokens;
--rollback ALTER TABLE catalog_verification DROP COLUMN input_tokens;
--rollback ALTER TABLE catalog_verification DROP COLUMN usage_confirmed;
