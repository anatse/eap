--liquibase formatted sql

--changeset ai-author:0264-ai-review-language
ALTER TABLE organization ADD COLUMN ai_review_language TEXT NOT NULL DEFAULT 'en'
    CHECK (ai_review_language IN ('en', 'ru'));

--rollback ALTER TABLE organization DROP COLUMN ai_review_language;
