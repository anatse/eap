--liquibase formatted sql

--changeset ai-author:0268-ai-review-finding-confirmation
CREATE TABLE ai_review_finding (
    comment_id UUID PRIMARY KEY REFERENCES commit_comment(id) ON DELETE CASCADE,
    review_run_id UUID NOT NULL REFERENCES ai_review_run(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL CHECK (fingerprint ~ '^[0-9a-f]{64}$'),
    category TEXT NOT NULL,
    severity TEXT NOT NULL CHECK (severity IN ('major', 'critical')),
    requirement_id TEXT,
    confirmed_by TEXT,
    confirmed_at TIMESTAMPTZ,
    UNIQUE (review_run_id, fingerprint),
    CHECK ((confirmed_by IS NULL) = (confirmed_at IS NULL))
);
