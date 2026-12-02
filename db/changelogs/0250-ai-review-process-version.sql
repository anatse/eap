--liquibase formatted sql

-- A process edit is a new review selection even when its tag and id remain
-- stable. Pin the selected version in the generation state.

--changeset ai-author:0250-ai-review-process-version
ALTER TABLE ai_review_generation
    ADD COLUMN process_version INTEGER NOT NULL DEFAULT 0 CHECK (process_version >= 0);

--rollback ALTER TABLE ai_review_generation DROP COLUMN process_version;
