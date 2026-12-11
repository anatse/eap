--liquibase formatted sql

--changeset ai-author:0262-ai-review-mr-snapshot
ALTER TABLE ai_review_run ADD COLUMN mr_snapshot JSONB;
UPDATE ai_review_run AS run
SET mr_snapshot = jsonb_build_object(
    'title', mr.title, 'description', mr.description, 'task_type', mr.change_intent, 'tags', mr.tags
)
FROM merge_request AS mr
WHERE mr.id = run.mr_id AND run.state IN ('queued', 'running');

--rollback ALTER TABLE ai_review_run DROP COLUMN mr_snapshot;
