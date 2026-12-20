--liquibase formatted sql

--changeset ai-author:0276-ai-review-fix-attempt-generation
ALTER TABLE ai_review_fix_attempt
    ADD COLUMN attempt_generation BIGINT NOT NULL DEFAULT 1 CHECK (attempt_generation > 0);

UPDATE ai_review_fix_attempt attempt
SET attempt_generation = task.attempt_generation
FROM agent_run worker
JOIN agent_task task ON task.id = worker.agent_task_id
WHERE worker.id = attempt.agent_run_id;

--rollback ALTER TABLE ai_review_fix_attempt DROP COLUMN attempt_generation;
