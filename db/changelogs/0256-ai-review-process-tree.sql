--liquibase formatted sql

--changeset ai-author:0256-ai-review-process-tree
ALTER TABLE ai_review_process ADD COLUMN tree JSONB;
UPDATE ai_review_process
SET tree = jsonb_build_object(
    'type', 'sequence',
    'blocks', (
        SELECT jsonb_agg(jsonb_build_object(
            'type', 'stage',
            'id', md5(ai_review_process.id::text || ':' || stage.ordinality::text)::uuid,
            'reviewers', stage.value,
            'supervisor_profile_id', ai_review_process.supervisor_profile_id
        ) ORDER BY stage.ordinality)
        FROM jsonb_array_elements(ai_review_process.stages) WITH ORDINALITY AS stage(value, ordinality)
    )
);
ALTER TABLE ai_review_process ALTER COLUMN tree SET NOT NULL;

CREATE TABLE ai_review_block_task (
    run_id UUID NOT NULL REFERENCES ai_review_run(id) ON DELETE CASCADE,
    block_path INTEGER[] NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'done', 'skipped', 'failed')),
    selected_case INTEGER,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, block_path)
);

--rollback DROP TABLE ai_review_block_task;
--rollback ALTER TABLE ai_review_process DROP COLUMN tree;
