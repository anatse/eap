--liquibase formatted sql

-- managed-mr-ai-review task 4.7: isolated historical process runs.

--changeset ai-author:0257-ai-review-dry-run
ALTER TABLE ai_review_run
    ADD COLUMN dry_run BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE ai_review_run
    DROP CONSTRAINT ai_review_run_identity_key;

CREATE UNIQUE INDEX ai_review_run_identity_key
    ON ai_review_run (repo_id, mr_id, head_sha, base_sha, generation, selected_tag)
    WHERE dry_run = false;

ALTER TABLE ai_review_run
    DROP CONSTRAINT ai_review_run_state_check,
    ADD CONSTRAINT ai_review_run_state_check
        CHECK (state IN ('queued', 'running', 'published', 'dry_run_completed', 'stale', 'cancelled', 'failed'));

CREATE TABLE ai_review_dry_run (
    id UUID PRIMARY KEY,
    run_id UUID NOT NULL UNIQUE REFERENCES ai_review_run(id) ON DELETE CASCADE,
    source_run_id UUID NOT NULL REFERENCES ai_review_run(id),
    requested_by TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'completed', 'cancelled', 'failed')),
    findings JSONB,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
);

--rollback DROP TABLE ai_review_dry_run;
--rollback ALTER TABLE ai_review_run DROP CONSTRAINT ai_review_run_state_check, ADD CONSTRAINT ai_review_run_state_check CHECK (state IN ('queued', 'running', 'published', 'stale', 'cancelled', 'failed'));
--rollback DROP INDEX ai_review_run_identity_key;
--rollback ALTER TABLE ai_review_run ADD CONSTRAINT ai_review_run_identity_key UNIQUE (repo_id, mr_id, head_sha, base_sha, generation, selected_tag);
--rollback ALTER TABLE ai_review_run DROP COLUMN dry_run;