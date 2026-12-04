--liquibase formatted sql

-- managed-mr-ai-review task 4.4 / REQ-CR-023: durable retry timing,
-- organization-fair claims and bounded AI Review model-call slots.

--changeset ai-author:0253-ai-review-queue
ALTER TABLE ai_review_run
    ADD COLUMN retry_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    ADD COLUMN retry_count INTEGER NOT NULL DEFAULT 0 CHECK (retry_count >= 0);

CREATE TABLE ai_review_queue_schedule (
    fairness_key UUID PRIMARY KEY,
    last_claimed_at TIMESTAMPTZ
);

INSERT INTO ai_review_queue_schedule (fairness_key)
SELECT DISTINCT COALESCE(repository.org_id, repository.id)
FROM ai_review_run
JOIN repository ON repository.id = ai_review_run.repo_id
WHERE ai_review_run.state IN ('queued', 'running')
ON CONFLICT (fairness_key) DO NOTHING;

CREATE TABLE ai_review_deployment_slot (
    id UUID PRIMARY KEY,
    deployment_id UUID NOT NULL REFERENCES catalog_entity(id) ON DELETE CASCADE,
    run_id UUID NOT NULL REFERENCES ai_review_run(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX ai_review_deployment_slot_active
    ON ai_review_deployment_slot (deployment_id, expires_at);

--rollback DROP INDEX ai_review_deployment_slot_active;
--rollback DROP TABLE ai_review_deployment_slot;
--rollback DROP TABLE ai_review_queue_schedule;
--rollback ALTER TABLE ai_review_run DROP COLUMN retry_count, DROP COLUMN retry_at;
