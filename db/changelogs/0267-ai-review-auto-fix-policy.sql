--liquibase formatted sql

--changeset ai-author:0267-ai-review-auto-fix-policy
ALTER TABLE ai_review_rule
    ADD COLUMN auto_fix_categories text[] NOT NULL DEFAULT ARRAY[]::text[],
    ADD CONSTRAINT ai_review_rule_auto_fix_categories_check CHECK (
        auto_fix_categories <@ ARRAY['correctness', 'security', 'tests', 'performance', 'style', 'other']::text[]
    );
