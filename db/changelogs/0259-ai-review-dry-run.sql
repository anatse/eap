--liquibase formatted sql

--changeset ai-author:0259-ai-review-dry-run
ALTER TABLE ai_review_run DROP CONSTRAINT IF EXISTS ai_review_run_identity_key;
ALTER TABLE ai_review_run DROP CONSTRAINT IF EXISTS ai_review_run_repo_id_mr_id_head_sha_generation_key;
ALTER TABLE ai_review_run
    ADD COLUMN dry_run BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN dry_run_result JSONB;
CREATE UNIQUE INDEX ai_review_run_identity_idx
    ON ai_review_run (repo_id, mr_id, head_sha, base_sha, generation, selected_tag)
    WHERE dry_run = false;
ALTER TABLE ai_review_run DROP CONSTRAINT IF EXISTS ai_review_run_state_check;
ALTER TABLE ai_review_run
    ADD CONSTRAINT ai_review_run_state_check
        CHECK (state IN ('queued', 'running', 'published', 'stale', 'cancelled', 'failed', 'dry_run_complete'));

--rollback ALTER TABLE ai_review_run DROP CONSTRAINT ai_review_run_state_check;
--rollback ALTER TABLE ai_review_run ADD CONSTRAINT ai_review_run_state_check CHECK (state IN ('queued', 'running', 'published', 'stale', 'cancelled', 'failed'));
--rollback DROP INDEX ai_review_run_identity_idx;
--rollback ALTER TABLE ai_review_run ADD CONSTRAINT ai_review_run_identity_key UNIQUE (repo_id, mr_id, head_sha, base_sha, generation, selected_tag);
--rollback ALTER TABLE ai_review_run DROP COLUMN dry_run_result, DROP COLUMN dry_run;
