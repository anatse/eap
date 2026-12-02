--liquibase formatted sql

-- Keep the currently selected trigger/process with the generation so a
-- title-to-tags switch or a changed winner starts a new identity.

--changeset ai-author:0249-ai-review-generation-selection
ALTER TABLE ai_review_generation
    ADD COLUMN trigger_mode TEXT NOT NULL DEFAULT 'title'
        CHECK (trigger_mode IN ('title', 'tags')),
    ADD COLUMN selected_tag TEXT,
    ADD COLUMN process_id UUID REFERENCES ai_review_process(id) ON DELETE SET NULL;

--rollback ALTER TABLE ai_review_generation DROP COLUMN process_id, DROP COLUMN selected_tag, DROP COLUMN trigger_mode;
