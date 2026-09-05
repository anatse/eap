--liquibase formatted sql

-- Backlog item 4 (tasks/impove_05_09.md): "MR дать возможность
-- добавлять и видеть список пользователей от которых ожидается ревью и
-- кто уже отревьювил" -- a per-MR "requested reviewers" list, distinct
-- from `mr_review` (which only ever has a row once someone has *actually*
-- reviewed). Seeded from backlog item 3's own `repo_default_reviewer`
-- list when a merge request is opened (`merge_requests.rs::
-- create_merge_request`), and separately addable/removable per MR
-- (a specific reviewer can be requested even without being a repo-wide
-- default).
--
-- Same "many small rows, one per (mr, subject)" shape
-- `repo_default_reviewer`/`repo_star` already established -- adding or
-- removing one requested reviewer is a single-row insert/delete, never
-- a read-modify-write of a whole array.
--
-- `ON DELETE CASCADE`: unlike `merge_request.stacked_on_mr_id` (no
-- delete route exists for a merge_request today, deliberately preserved
-- as an orphan-pointer target), a requested-reviewer row has no meaning
-- once its own merge request is gone -- there is no future feature this
-- session's own established precedent anticipates that would want it to
-- survive as an orphan.

--changeset ai-author:0096-mr-requested-reviewer
CREATE TABLE mr_requested_reviewer (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    mr_id UUID NOT NULL REFERENCES merge_request(id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    requested_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (mr_id, subject)
);
CREATE INDEX mr_requested_reviewer_mr_id_idx ON mr_requested_reviewer (mr_id);

--rollback DROP INDEX mr_requested_reviewer_mr_id_idx;
--rollback DROP TABLE mr_requested_reviewer;
