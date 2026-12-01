--liquibase formatted sql

-- managed-mr-ai-review task 1.6 / REQ-CR-014: the durable result channel of the
-- read-only reviewer role (D6). A reviewer job binds one managed Agent Run's task
-- to the exact work identity it reviews -- `(repo_id, mr_id, head_sha, generation)`
-- -- so `publish_reviewer_result` can take only the run and never trust a model's
-- claim about which merge request or generation it is reporting on.
--
-- `kind = 'synthesis'` is the synthesizer's result (position 0); reviewers use
-- positions 1..=5. A result is keyed by the same identity as its job, so a retry
-- overwrites the same row and another generation can never read it.

--changeset ai-author:0240-ai-review-reviewer-result
CREATE TABLE ai_review_reviewer_job (
    repo_id UUID NOT NULL,
    mr_id UUID NOT NULL,
    head_sha TEXT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation > 0),
    kind TEXT NOT NULL CHECK (kind IN ('reviewer', 'synthesis')),
    position SMALLINT NOT NULL CHECK (position BETWEEN 0 AND 5),
    agent_task_id UUID NOT NULL UNIQUE REFERENCES agent_task(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, mr_id, head_sha, generation, kind, position),
    FOREIGN KEY (repo_id, mr_id) REFERENCES ai_review_generation (repo_id, mr_id) ON DELETE CASCADE,
    CHECK ((kind = 'synthesis' AND position = 0) OR (kind = 'reviewer' AND position BETWEEN 1 AND 5))
);

CREATE TABLE ai_review_reviewer_result (
    repo_id UUID NOT NULL,
    mr_id UUID NOT NULL,
    head_sha TEXT NOT NULL,
    generation BIGINT NOT NULL,
    kind TEXT NOT NULL,
    position SMALLINT NOT NULL,
    body TEXT NOT NULL CHECK (length(btrim(body)) > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, mr_id, head_sha, generation, kind, position),
    FOREIGN KEY (repo_id, mr_id, head_sha, generation, kind, position)
        REFERENCES ai_review_reviewer_job (repo_id, mr_id, head_sha, generation, kind, position) ON DELETE CASCADE
);

--rollback DROP TABLE ai_review_reviewer_result;
--rollback DROP TABLE ai_review_reviewer_job;
