--liquibase formatted sql

--changeset ai-author:0187-product-process-resolved-agent-profile
ALTER TABLE product_process_execution
    ADD COLUMN resolved_profile_id TEXT,
    ADD COLUMN resolved_profile_version INT CHECK (resolved_profile_version IS NULL OR resolved_profile_version > 0),
    ADD CONSTRAINT product_process_execution_resolved_profile_pair CHECK (
        (resolved_profile_id IS NULL) = (resolved_profile_version IS NULL)
    );

--rollback ALTER TABLE product_process_execution DROP CONSTRAINT product_process_execution_resolved_profile_pair;
--rollback ALTER TABLE product_process_execution DROP COLUMN resolved_profile_version;
--rollback ALTER TABLE product_process_execution DROP COLUMN resolved_profile_id;
