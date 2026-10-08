--liquibase formatted sql

-- Git Discovery results belong to one verified Explore Run and one durable visit.
-- Git-only launches keep the absence of a separate intent explicit.

--changeset ai-author:0193-product-process-git-discovery-run-result
ALTER TABLE product_process_discovery_result
    ALTER COLUMN intent_sha DROP NOT NULL,
    DROP CONSTRAINT product_process_discovery_result_intent_sha_check,
    ADD CONSTRAINT product_process_discovery_result_intent_sha_check
        CHECK (intent_sha IS NULL OR intent_sha ~ '^[0-9a-f]{40,64}$'),
    ADD COLUMN source_run_id UUID,
    ADD COLUMN visit_number INTEGER,
    ADD CONSTRAINT product_process_discovery_result_run_visit_pair
        CHECK ((source_run_id IS NULL) = (visit_number IS NULL));

CREATE UNIQUE INDEX product_process_discovery_result_source_run_idx
    ON product_process_discovery_result (source_run_id)
    WHERE source_run_id IS NOT NULL;

--rollback DROP INDEX product_process_discovery_result_source_run_idx;
--rollback ALTER TABLE product_process_discovery_result DROP CONSTRAINT product_process_discovery_result_run_visit_pair;
--rollback ALTER TABLE product_process_discovery_result DROP COLUMN visit_number;
--rollback ALTER TABLE product_process_discovery_result DROP COLUMN source_run_id;
--rollback ALTER TABLE product_process_discovery_result DROP CONSTRAINT product_process_discovery_result_intent_sha_check;
--rollback ALTER TABLE product_process_discovery_result ADD CONSTRAINT product_process_discovery_result_intent_sha_check CHECK (intent_sha ~ '^[0-9a-f]{40,64}$');
--rollback ALTER TABLE product_process_discovery_result ALTER COLUMN intent_sha SET NOT NULL;