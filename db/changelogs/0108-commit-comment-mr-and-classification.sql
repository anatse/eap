--liquibase formatted sql

-- `agent-task-orchestration` task 4.1. Before this, a comment could
-- only ever anchor to a commit (`sha TEXT NOT NULL`) -- there was
-- nowhere for a reviewer's remark on a merge request itself to live:
-- `mr_review` carries only `state` (`approved`/`changes_requested`),
-- no text at all. `sha` becomes nullable, `mr_id` is added, and exactly
-- one of the two is set -- same one-of-two shape already established
-- for `webhook_delivery_event_shape_chk` (`0103`) and the layered
-- policies' own one-of-org/repo CHECK (`0099`).
--
-- Classification is a plain, always-optional attribute of the comment
-- itself, not a new kind of row: `category` (`comment`/`improvement`/
-- `issue`) may be set on either shape (commit or MR) -- an ordinary
-- human comment on a commit is not required to carry one. `severity`
-- (`minor`/`major`/`blocking`) is meaningful only for `category =
-- 'issue'`, and the CHECK enforces that directly rather than leaving it
-- to convention: present when (and only when) the category is `issue`.
--
-- Named trap (tasks.md's own): `commit_comment` keeps its name here on
-- purpose. It now lies about what the table holds, but renaming it is
-- separate work with its own real cost (every reference in code,
-- indexes, REST paths) and does not belong in this change.

--changeset ai-author:0108-commit-comment-mr-and-classification
ALTER TABLE commit_comment ALTER COLUMN sha DROP NOT NULL;
ALTER TABLE commit_comment ADD COLUMN mr_id UUID REFERENCES merge_request(id) ON DELETE CASCADE;
ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_target_pair_chk
    CHECK ((sha IS NOT NULL) <> (mr_id IS NOT NULL));

ALTER TABLE commit_comment ADD COLUMN category TEXT CHECK (category IN ('comment', 'improvement', 'issue'));
ALTER TABLE commit_comment ADD COLUMN severity TEXT CHECK (severity IN ('minor', 'major', 'blocking'));
-- `category = 'issue'` alone is NULL (not false) when `category IS NULL`,
-- and a NULL CHECK result passes -- `COALESCE(..., false)` collapses that
-- case to false explicitly, so severity is refused whenever category
-- isn't exactly 'issue', category NULL included.
ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_severity_only_for_issue_chk
    CHECK (COALESCE(category = 'issue', false) = (severity IS NOT NULL));

-- The commit-comment path's own existing read pattern
-- (`commit_comment_repo_sha_idx`) stays useful for `sha IS NOT NULL`
-- rows; this is its MR-side counterpart.
CREATE INDEX commit_comment_mr_id_idx ON commit_comment (mr_id) WHERE mr_id IS NOT NULL;

--rollback DROP INDEX commit_comment_mr_id_idx;
--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_severity_only_for_issue_chk;
--rollback ALTER TABLE commit_comment DROP COLUMN severity;
--rollback ALTER TABLE commit_comment DROP COLUMN category;
--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_target_pair_chk;
--rollback ALTER TABLE commit_comment DROP COLUMN mr_id;
--rollback ALTER TABLE commit_comment ALTER COLUMN sha SET NOT NULL;
