--liquibase formatted sql

-- `review-work-items` task 2.2 (design.md R1: "Ответ указывает root и
-- parent в том же обсуждении; цикл или чужой MR запрещены"): a comment
-- may reply to another comment in the same discussion.
--
-- `parent_id` is the comment this one directly replies to -- `NULL` for
-- a root comment (a comment that starts its own discussion, exactly as
-- every comment was before this task). `root_id` is `NULL` for a root
-- comment too (its own id already *is* the root -- no self-referencing
-- default needed) and the real root's id for every reply, however deep
-- the reply chain, so a reader can always find "which discussion does
-- this belong to" and "what does the root itself say" with a single
-- indexed lookup, never a recursive walk up parent_id.
--
-- A cycle is impossible by construction: `parent_id` can only ever name
-- an already-existing row (this is an INSERT-only column, never
-- updated), so a comment can never become its own ancestor. The
-- `commit_comment_parent_not_self_chk` below only guards the one
-- degenerate case construction alone doesn't rule out: a caller passing
-- its own freshly-generated id as its own parent in the same INSERT.
--
-- `ON DELETE SET NULL` even though nothing deletes a comment today
-- (matches this table's own existing FK convention, e.g. `grant_id` in
-- `0120`) -- a reply's own body and attribution must survive regardless
-- of what happens to its parent/root later.

--changeset ai-author:0121-commit-comment-reply-tree
ALTER TABLE commit_comment ADD COLUMN parent_id UUID NULL REFERENCES commit_comment(id) ON DELETE SET NULL;
ALTER TABLE commit_comment ADD COLUMN root_id UUID NULL REFERENCES commit_comment(id) ON DELETE SET NULL;

ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_parent_not_self_chk CHECK (parent_id IS NULL OR parent_id != id);

-- A reply always names both together; a root names neither -- the same
-- "all or none" pairing convention `commit_comment_grant_snapshot_chk`
-- (`0120`) already uses.
ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_reply_pair_chk CHECK ((parent_id IS NULL) = (root_id IS NULL));

-- Every reply lookup for one discussion goes through root_id; NULLs
-- (every root comment) are excluded since they're never queried this way.
CREATE INDEX commit_comment_root_id_idx ON commit_comment (root_id) WHERE root_id IS NOT NULL;

--rollback DROP INDEX commit_comment_root_id_idx;
--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_reply_pair_chk;
--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_parent_not_self_chk;
--rollback ALTER TABLE commit_comment DROP COLUMN root_id;
--rollback ALTER TABLE commit_comment DROP COLUMN parent_id;
