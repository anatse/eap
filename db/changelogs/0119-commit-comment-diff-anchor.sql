--liquibase formatted sql

-- `review-work-items` task 2.1 (design.md R1): a comment anchored to a
-- merge request MAY additionally carry a diff anchor -- the exact
-- (base, head) commit pair it was composed against, which side of the
-- diff (`old`/`new`) the line belongs to, and an optional line range.
-- `file_path`/`line` already exist (`0019`) and are reused as the
-- anchor's path and range start; only the diff-specific fields are new.
--
-- The anchor is deliberately a property of an `mr_id`-targeted row, not
-- a third target shape: a commit-only comment (`sha IS NOT NULL`) has
-- no diff to anchor against, since there is no second side to diff it
-- with. `commit_comment_diff_anchor_chk` ties the four anchor fields
-- together (all four or none) and requires `mr_id`/`file_path`/`line`
-- whenever the anchor is present, so a caller cannot set a diff side
-- without a place to put it.
--
-- `line_end`, when set, makes `line` the range start -- a single-line
-- anchor simply omits it, rather than duplicating `line` into it.

--changeset ai-author:0119-commit-comment-diff-anchor
ALTER TABLE commit_comment ADD COLUMN diff_base_sha TEXT;
ALTER TABLE commit_comment ADD COLUMN diff_head_sha TEXT;
ALTER TABLE commit_comment ADD COLUMN side TEXT CHECK (side IN ('old', 'new'));
ALTER TABLE commit_comment ADD COLUMN line_end INT;

ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_diff_anchor_chk
    CHECK (
        (diff_base_sha IS NOT NULL) = (diff_head_sha IS NOT NULL)
        AND (diff_base_sha IS NOT NULL) = (side IS NOT NULL)
        AND (diff_base_sha IS NULL OR mr_id IS NOT NULL)
        AND (diff_base_sha IS NULL OR (file_path IS NOT NULL AND line IS NOT NULL))
    );

ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_line_end_chk
    CHECK (line_end IS NULL OR (diff_base_sha IS NOT NULL AND line_end >= line));

--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_line_end_chk;
--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_diff_anchor_chk;
--rollback ALTER TABLE commit_comment DROP COLUMN line_end;
--rollback ALTER TABLE commit_comment DROP COLUMN side;
--rollback ALTER TABLE commit_comment DROP COLUMN diff_head_sha;
--rollback ALTER TABLE commit_comment DROP COLUMN diff_base_sha;
