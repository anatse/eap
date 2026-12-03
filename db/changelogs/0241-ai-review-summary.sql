--liquibase formatted sql

-- managed-mr-ai-review task 2.1 / REQ-CR-015: one durable summary per review identity.
-- The row is the idempotency of publishing (a retry finds it and posts nothing), the link a
-- person sees (comment_id) and the stale lifecycle of an older generation (stale_at, set once,
-- plus the reply that told the old discussion so).

--changeset ai-author:0241-ai-review-summary
CREATE TABLE ai_review_summary (
    repo_id UUID NOT NULL,
    mr_id UUID NOT NULL,
    head_sha TEXT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation > 0),
    comment_id UUID NOT NULL REFERENCES commit_comment(id) ON DELETE CASCADE,
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    stale_at TIMESTAMPTZ,
    stale_reply_comment_id UUID REFERENCES commit_comment(id) ON DELETE SET NULL,
    PRIMARY KEY (repo_id, mr_id, head_sha, generation),
    FOREIGN KEY (repo_id, mr_id) REFERENCES ai_review_generation (repo_id, mr_id) ON DELETE CASCADE
);

CREATE INDEX ai_review_summary_mr_idx ON ai_review_summary (repo_id, mr_id, created_at DESC);

--rollback DROP INDEX ai_review_summary_mr_idx;
--rollback DROP TABLE ai_review_summary;
