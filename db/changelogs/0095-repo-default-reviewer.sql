--liquibase formatted sql

-- Backlog item 3 (tasks/impove_05_09.md): "В настройках MR для
-- репозитория дать возможность настроить дефолтных ревьюверов" -- a
-- flat, repo-scoped list of subjects auto-suggested as reviewers on
-- every new merge request against this repo, GitLab's own "default
-- merge request reviewers" concept. Deliberately its own small table
-- (one row per (repo, subject), the same "many small rows" shape
-- `branch_protection`/`role_binding`/`ssh_public_key` already use) --
-- not an array column on some other settings row, so adding/removing
-- one reviewer is a single-row insert/delete, not a read-modify-write
-- of a whole array under a race with a concurrent edit.
--
-- No FK to a user table (none exists -- same reasoning
-- `0006-personal-access-token.sql` already gives for `subject` in
-- general): a subject here is whatever identity string a real Keycloak
-- user or agent PAT owns, verified at the point it's actually used
-- (opening an MR), not before.

--changeset ai-author:0095-repo-default-reviewer
CREATE TABLE repo_default_reviewer (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, subject)
);
CREATE INDEX repo_default_reviewer_repo_id_idx ON repo_default_reviewer (repo_id);

--rollback DROP INDEX repo_default_reviewer_repo_id_idx;
--rollback DROP TABLE repo_default_reviewer;
