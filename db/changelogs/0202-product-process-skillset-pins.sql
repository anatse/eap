-- REQ-PLW-023: keep the selected stage skillset versions and content with each invocation.
--changeset ai-author:0202-product-process-skillset-pins
ALTER TABLE product_process_execution
    ADD COLUMN resolved_skillsets JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(resolved_skillsets) = 'array');
--rollback ALTER TABLE product_process_execution DROP COLUMN resolved_skillsets;
