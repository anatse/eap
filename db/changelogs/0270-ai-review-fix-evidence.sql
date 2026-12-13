--liquibase formatted sql

--changeset ai-author:0270-ai-review-fix-evidence
ALTER TABLE ai_review_finding ADD COLUMN normalized_title TEXT;
ALTER TABLE ai_review_fix_attempt
    ADD COLUMN evidence_execution_id UUID REFERENCES validation_execution(id) ON DELETE SET NULL;
