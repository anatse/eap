--liquibase formatted sql

--changeset ai-author:0271-ai-review-fix-task
ALTER TABLE ai_review_follow_up
    ADD COLUMN fix_task_id UUID UNIQUE REFERENCES agent_task(id) ON DELETE SET NULL;

--rollback ALTER TABLE ai_review_follow_up DROP COLUMN fix_task_id;
