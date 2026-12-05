--liquibase formatted sql

--changeset ai-author:0251-ai-review-context-pack
ALTER TABLE ai_review_run
    ADD COLUMN context_manifest JSONB,
    ADD COLUMN context_blocker TEXT,
    ADD CONSTRAINT ai_review_context_result_check
        CHECK (context_manifest IS NULL OR context_blocker IS NULL);

--rollback ALTER TABLE ai_review_run DROP CONSTRAINT ai_review_context_result_check, DROP COLUMN context_blocker, DROP COLUMN context_manifest;
