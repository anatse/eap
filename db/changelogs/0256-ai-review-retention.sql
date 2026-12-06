--liquibase formatted sql

--changeset ai-author:0256-ai-review-retention
ALTER TABLE agent_run_journal_entry ADD COLUMN deleted_at TIMESTAMPTZ;
ALTER TABLE ai_review_reviewer_result ADD COLUMN deleted_at TIMESTAMPTZ;
ALTER TABLE ai_review_summary ADD COLUMN deleted_at TIMESTAMPTZ;
ALTER TABLE commit_comment ADD COLUMN body_deleted_at TIMESTAMPTZ;

--rollback ALTER TABLE commit_comment DROP COLUMN body_deleted_at;
--rollback ALTER TABLE ai_review_summary DROP COLUMN deleted_at;
--rollback ALTER TABLE ai_review_reviewer_result DROP COLUMN deleted_at;
--rollback ALTER TABLE agent_run_journal_entry DROP COLUMN deleted_at;
