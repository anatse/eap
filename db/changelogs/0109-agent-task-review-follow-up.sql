--liquibase formatted sql

-- `agent-task-orchestration` task 5.1. A review follow-up is a platform
-- generated queue item, distinct from a manually-created task that happens
-- to point at the same merge request. Keeping the kind in the row lets the
-- deduplication rule protect the feedback workflow without suppressing a
-- legitimate manual task.

-- Active includes an already claimed task: new feedback must not create a
-- second response task while the first one is being worked on. A completed
-- or cancelled task releases the MR for a later feedback occasion.

--changeset ai-author:0109-agent-task-review-follow-up
ALTER TABLE agent_task ADD COLUMN task_kind TEXT NOT NULL DEFAULT 'manual';
ALTER TABLE agent_task ADD CONSTRAINT agent_task_kind_chk
    CHECK (task_kind IN ('manual', 'review_follow_up'));
CREATE UNIQUE INDEX agent_task_active_review_follow_up_uq
    ON agent_task (merge_request_id)
    WHERE task_kind = 'review_follow_up'
      AND status IN ('open', 'in_progress', 'blocked')
      AND merge_request_id IS NOT NULL;

--rollback DROP INDEX agent_task_active_review_follow_up_uq;
--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_kind_chk;
--rollback ALTER TABLE agent_task DROP COLUMN task_kind;
