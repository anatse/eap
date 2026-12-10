--liquibase formatted sql

--changeset ai-author:0259-ai-review-dry-run
ALTER TABLE ai_review_run ADD COLUMN dry_run_result JSONB;

--rollback ALTER TABLE ai_review_run DROP COLUMN dry_run_result;
