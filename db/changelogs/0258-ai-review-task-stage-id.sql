--liquibase formatted sql

--changeset ai-author:0258-ai-review-task-stage-id
ALTER TABLE ai_review_process_task ADD COLUMN stage_id UUID;

--rollback ALTER TABLE ai_review_process_task DROP COLUMN stage_id;
