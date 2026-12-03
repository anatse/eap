--liquibase formatted sql

-- managed-mr-ai-review task 1.1 / REQ-CR-014: one disabled-by-default
-- AI-review rule per repository (at most five reviewer agents), the durable
-- per-(repo, MR) marker generation, and the run identity
-- `(repo_id, mr_id, head_sha, generation)`.
--
-- The unique constraint on `ai_review_run` is the idempotency boundary: a
-- re-delivered MR event, a restart, or a concurrent delivery loses the insert
-- race and creates no second run. The generation upsert in
-- `PostgresAiReviewRuleRepository::observe_title` moves the counter only on an
-- absent→present marker transition, including the implicit initial absence.

--changeset ai-author:0239-managed-mr-ai-review-state
CREATE TABLE ai_review_rule (
    repo_id UUID PRIMARY KEY REFERENCES repository(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    sequence_mode TEXT NOT NULL DEFAULT 'sequential' CHECK (sequence_mode IN ('sequential', 'parallel')),
    synthesizer_model TEXT,
    token_budget BIGINT CHECK (token_budget IS NULL OR token_budget > 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- A configured-but-disabled rule may keep an incomplete configuration; an
    -- enabled one must be able to run before the first model call.
    CHECK (NOT enabled OR (synthesizer_model IS NOT NULL AND token_budget IS NOT NULL))
);

CREATE TABLE ai_review_rule_reviewer (
    repo_id UUID NOT NULL REFERENCES ai_review_rule(repo_id) ON DELETE CASCADE,
    position SMALLINT NOT NULL CHECK (position BETWEEN 1 AND 5),
    model TEXT NOT NULL CHECK (length(btrim(model)) > 0),
    focus TEXT NOT NULL DEFAULT '',
    skills TEXT[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (repo_id, position)
);

CREATE TABLE ai_review_generation (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    mr_id UUID NOT NULL REFERENCES merge_request(id) ON DELETE CASCADE,
    generation BIGINT NOT NULL DEFAULT 0 CHECK (generation >= 0),
    marker_present BOOLEAN NOT NULL DEFAULT false,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, mr_id)
);

CREATE TABLE ai_review_run (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL,
    mr_id UUID NOT NULL,
    head_sha TEXT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation > 0),
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'running', 'published', 'stale', 'cancelled', 'failed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, mr_id, head_sha, generation),
    FOREIGN KEY (repo_id, mr_id) REFERENCES ai_review_generation (repo_id, mr_id) ON DELETE CASCADE
);

--rollback DROP TABLE ai_review_run;
--rollback DROP TABLE ai_review_generation;
--rollback DROP TABLE ai_review_rule_reviewer;
--rollback DROP TABLE ai_review_rule;
