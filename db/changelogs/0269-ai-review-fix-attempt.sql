--liquibase formatted sql

--changeset ai-author:0269-ai-review-fix-attempt
CREATE TABLE ai_review_fix_attempt (
    agent_run_id UUID PRIMARY KEY REFERENCES agent_run(id) ON DELETE CASCADE,
    finding_comment_id UUID NOT NULL REFERENCES ai_review_finding(comment_id) ON DELETE CASCADE,
    applied_commit TEXT,
    applied_at TIMESTAMPTZ,
    CHECK ((applied_commit IS NULL) = (applied_at IS NULL))
);

CREATE INDEX ai_review_fix_attempt_finding_idx ON ai_review_fix_attempt (finding_comment_id);
