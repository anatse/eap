--liquibase formatted sql

-- `review-work-items` task 2.6 (design.md "Атрибуция", REQ-CR-012): a
-- comment's `author_subject` alone cannot distinguish a human posting
-- directly from one of their agent grants posting on their behalf --
-- every agent grant is minted with `subject = its human owner's own
-- subject` (`apps/server/src/pats.rs`), so two different agent grants
-- of the same person are indistinguishable from each other and from the
-- person themselves by `author_subject` alone.
--
-- `author_kind` mirrors `mr_review.author_kind` (`0042`) exactly, same
-- vocabulary, its own column for the same "crates/metadata cannot
-- depend on crates/auth" reason that column's own doc already gives.
--
-- `grant_id` is a real FK to the grant (`personal_access_token`) that
-- authenticated this write, when it was PAT-authenticated at all --
-- `ON DELETE SET NULL` for the same reason `agent_run.grant_id` (`0081`)
-- already uses it: a comment's own history must survive whatever
-- happens to the grant later. `grant_name_snapshot` is captured at
-- write time, not joined live to `personal_access_token.name` -- a
-- grant renamed afterward must not rewrite this comment's own history
-- (this task's own named trap, the flip side of it: a request-supplied
-- name is never used either; this snapshot only ever comes from the
-- verified grant row itself, at the moment of the write).
--
-- `agent_run_id` is a real FK to the durable Agent Run this grant was
-- minted for (`agent_run`, when the grant is run-bound at all --
-- `0088`'s own `personal_access_token.agent_run_id`), giving a reader a
-- real link to that run's own record, not just a name.
--
-- All four columns are NULL for every row before this changeset and for
-- any JWT-authenticated (non-PAT) write going forward -- an honest
-- "no attribution recorded here," never a guess.

--changeset ai-author:0120-commit-comment-attribution
ALTER TABLE commit_comment ADD COLUMN author_kind TEXT CHECK (author_kind IN ('human', 'agent'));
ALTER TABLE commit_comment ADD COLUMN grant_id UUID NULL REFERENCES personal_access_token(id) ON DELETE SET NULL;
ALTER TABLE commit_comment ADD COLUMN grant_name_snapshot TEXT NULL;
ALTER TABLE commit_comment ADD COLUMN agent_run_id UUID NULL REFERENCES agent_run(id) ON DELETE SET NULL;

-- A snapshot name only means something alongside the grant it was taken
-- from; the reverse fixture (a grant id with no name) is caught here too,
-- since either one implies a real PAT-authenticated write.
ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_grant_snapshot_chk
    CHECK ((grant_id IS NULL) = (grant_name_snapshot IS NULL));

--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_grant_snapshot_chk;
--rollback ALTER TABLE commit_comment DROP COLUMN agent_run_id;
--rollback ALTER TABLE commit_comment DROP COLUMN grant_name_snapshot;
--rollback ALTER TABLE commit_comment DROP COLUMN grant_id;
--rollback ALTER TABLE commit_comment DROP COLUMN author_kind;
