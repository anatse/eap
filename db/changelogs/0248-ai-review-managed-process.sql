--liquibase formatted sql

-- managed-mr-ai-review task 3.3: pin every run to the exact base and selected
-- tag, retain managed stage tasks, and deduplicate human-triggered reruns.

--changeset ai-author:0248-ai-review-managed-process
ALTER TABLE ai_review_rule
    ADD COLUMN trigger_mode TEXT NOT NULL DEFAULT 'title'
        CHECK (trigger_mode IN ('title', 'tags'));

ALTER TABLE ai_review_run
    ADD COLUMN base_sha TEXT NOT NULL DEFAULT '',
    ADD COLUMN selected_tag TEXT NOT NULL DEFAULT '',
    ADD COLUMN process_id UUID REFERENCES ai_review_process(id) ON DELETE SET NULL,
    ADD COLUMN process_version INTEGER,
    ADD COLUMN current_stage SMALLINT NOT NULL DEFAULT 0 CHECK (current_stage >= 0);

ALTER TABLE ai_review_run
    DROP CONSTRAINT ai_review_run_repo_id_mr_id_head_sha_generation_key;
ALTER TABLE ai_review_run
    ADD CONSTRAINT ai_review_run_identity_key
        UNIQUE (repo_id, mr_id, head_sha, base_sha, generation, selected_tag);

ALTER TABLE ai_review_summary
    ADD COLUMN base_sha TEXT NOT NULL DEFAULT '',
    ADD COLUMN selected_tag TEXT NOT NULL DEFAULT '';
ALTER TABLE ai_review_summary
    DROP CONSTRAINT ai_review_summary_pkey;
ALTER TABLE ai_review_summary
    ADD PRIMARY KEY (repo_id, mr_id, head_sha, base_sha, generation, selected_tag);

CREATE TABLE ai_review_process_task (
    review_run_id UUID NOT NULL REFERENCES ai_review_run(id) ON DELETE CASCADE,
    stage SMALLINT NOT NULL CHECK (stage >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('reviewer', 'supervisor')),
    position SMALLINT NOT NULL CHECK (position >= 0),
    profile_id UUID NOT NULL REFERENCES catalog_entity(id),
    agent_task_id UUID NOT NULL UNIQUE REFERENCES agent_task(id) ON DELETE CASCADE,
    result_body TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    PRIMARY KEY (review_run_id, stage, kind, position),
    CHECK ((result_body IS NULL) = (completed_at IS NULL))
);

CREATE TABLE ai_review_manual_request (
    repo_id UUID NOT NULL,
    mr_id UUID NOT NULL,
    idempotency_key TEXT NOT NULL CHECK (length(btrim(idempotency_key)) BETWEEN 1 AND 200),
    review_run_id UUID NOT NULL REFERENCES ai_review_run(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, mr_id, idempotency_key)
);

--rollback DROP TABLE ai_review_manual_request;
--rollback DROP TABLE ai_review_process_task;
--rollback ALTER TABLE ai_review_summary DROP CONSTRAINT ai_review_summary_pkey;
--rollback ALTER TABLE ai_review_summary DROP COLUMN selected_tag, DROP COLUMN base_sha;
--rollback ALTER TABLE ai_review_summary ADD PRIMARY KEY (repo_id, mr_id, head_sha, generation);
--rollback ALTER TABLE ai_review_run DROP CONSTRAINT ai_review_run_identity_key;
--rollback ALTER TABLE ai_review_run ADD CONSTRAINT ai_review_run_repo_id_mr_id_head_sha_generation_key UNIQUE (repo_id, mr_id, head_sha, generation);
--rollback ALTER TABLE ai_review_run DROP COLUMN current_stage, DROP COLUMN process_version, DROP COLUMN process_id, DROP COLUMN selected_tag, DROP COLUMN base_sha;
--rollback ALTER TABLE ai_review_rule DROP COLUMN trigger_mode;
