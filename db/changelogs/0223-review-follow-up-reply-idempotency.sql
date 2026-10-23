--liquibase formatted sql

-- managed-agent-operability task 1.4 / REQ-MAR-005:
-- one reply per review issue in a follow-up aggregate. A new review occasion
-- gets a new task and therefore a new reply identity.

--changeset ai-author:0217-review-follow-up-reply-idempotency
ALTER TABLE agent_task_review_link
    ADD COLUMN reply_comment_id UUID REFERENCES commit_comment(id) ON DELETE SET NULL;

CREATE UNIQUE INDEX agent_task_review_link_reply_comment_uq
    ON agent_task_review_link (reply_comment_id)
    WHERE reply_comment_id IS NOT NULL;

--rollback DROP INDEX agent_task_review_link_reply_comment_uq;
--rollback ALTER TABLE agent_task_review_link DROP COLUMN reply_comment_id;
