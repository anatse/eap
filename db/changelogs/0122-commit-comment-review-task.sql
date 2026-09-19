--liquibase formatted sql

--changeset platform:0122-commit-comment-review-task
ALTER TABLE commit_comment ADD COLUMN review_state TEXT CHECK (review_state IN ('open', 'addressed', 'resolved', 'dismissed'));
UPDATE commit_comment SET review_state = 'open' WHERE category = 'issue';

CREATE TABLE commit_comment_review_history (
    id UUID PRIMARY KEY,
    comment_id UUID NOT NULL REFERENCES commit_comment(id) ON DELETE CASCADE,
    from_state TEXT CHECK (from_state IN ('open', 'addressed', 'resolved', 'dismissed')),
    to_state TEXT NOT NULL CHECK (to_state IN ('open', 'addressed', 'resolved', 'dismissed')),
    actor_subject TEXT NOT NULL,
    actor_kind TEXT CHECK (actor_kind IN ('human', 'agent')),
    agent_run_id UUID REFERENCES agent_run(id),
    reason TEXT,
    category_before TEXT,
    category_after TEXT,
    severity_before TEXT,
    severity_after TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO commit_comment_review_history
    (id, comment_id, from_state, to_state, actor_subject, actor_kind, agent_run_id, reason,
     category_before, category_after, severity_before, severity_after)
SELECT gen_random_uuid(), id, NULL, 'open', author_subject, author_kind, agent_run_id,
       'legacy classification migrated', category, category, severity, severity
FROM commit_comment WHERE category = 'issue';

CREATE INDEX commit_comment_review_history_comment_created_idx
    ON commit_comment_review_history (comment_id, created_at, id);
