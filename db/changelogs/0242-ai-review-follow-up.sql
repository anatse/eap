--liquibase formatted sql

-- managed-mr-ai-review task 2.2 / REQ-CR-015: optional follow-up tasks for critical findings.
-- The rule carries the opt-in flag (default off), and one task per fingerprint
-- `(repo, MR, file, category, normalized title)` -- never per head SHA or generation -- so the
-- same problem found again points at the task that already tracks it.

--changeset ai-author:0242-ai-review-follow-up
ALTER TABLE ai_review_rule ADD COLUMN follow_up_tasks BOOLEAN NOT NULL DEFAULT false;

CREATE TABLE ai_review_follow_up (
    repo_id UUID NOT NULL,
    mr_id UUID NOT NULL,
    file TEXT NOT NULL,
    category TEXT NOT NULL,
    normalized_title TEXT NOT NULL,
    task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, mr_id, file, category, normalized_title)
);

--rollback DROP TABLE ai_review_follow_up;
--rollback ALTER TABLE ai_review_rule DROP COLUMN follow_up_tasks;
