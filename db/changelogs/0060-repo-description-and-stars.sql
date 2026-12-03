--liquibase formatted sql

-- Backlog item 2 (tasks/impr_and_errors.md's own "Наброски" list): a
-- GitVerse-style "about this repository" sidebar. Two real new pieces of
-- state -- everything else the sidebar shows (size, README presence,
-- fork count, language breakdown, community-standards checklist) is
-- computed live from git/existing rows, not stored.

--changeset ai-author:0060-repository-description
ALTER TABLE repository ADD COLUMN description TEXT;

--rollback ALTER TABLE repository DROP COLUMN description;

--changeset ai-author:0060-repo-star
-- One row per (repo, subject) that starred it -- GitHub/GitVerse's own
-- "favorite" concept. `subject` is the Keycloak `sub` (matches every
-- other per-identity table in this schema, e.g. `mr_review.reviewer_subject`),
-- never a display name. `PRIMARY KEY (repo_id, subject)` is itself the
-- idempotency guard: starring twice is a no-op, not a second row.
CREATE TABLE repo_star (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, subject)
);

--rollback DROP TABLE repo_star;
