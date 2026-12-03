--liquibase formatted sql

-- Stacked pull requests (backlog item from tasks/impr_and_errors.md's
-- "Наброски" intro): lets a new MR target another *open* MR's own source
-- branch instead of the repo's real trunk, so work on the next change can
-- start before the previous one is reviewed/merged (GitHub Origin /
-- Graphite-style stacking).
--
-- `stacked_on_mr_id` is a lineage pointer, not a "current live base"
-- pointer -- it is set once at creation and never changes, even after the
-- referenced MR merges (at which point `apps/server::merge_requests::
-- merge_merge_request` retargets this row's own `target_repo_id`/
-- `target_branch` to the merged MR's real target, but leaves this column
-- alone, the same way `repository.fork_parent_id` stays set even though a
-- fork's own contents diverge from its parent over time).
--
-- No cycle-detection code is needed anywhere: the row referenced by
-- `stacked_on_mr_id` must already exist in this table for the FK to be
-- satisfiable, and this column is immutable after creation (same
-- discipline as `target_branch`/`source_branch`/`source_repo_id` -- see
-- this table's own `0015` doc) -- so a chain can only ever be built by
-- appending an already-real row to the end, never by an already-created
-- row later pointing back into a chain that includes itself.
--
-- `ON DELETE SET NULL`, matching `0011-repository-fork-lineage.sql`'s own
-- reasoning verbatim: no route deletes a `merge_request` row today, but
-- if one is ever added, deleting the parent should orphan the pointer,
-- not cascade into deleting every MR stacked on top of it.

--changeset ai-author:0058-merge-request-stacked-on
ALTER TABLE merge_request ADD COLUMN stacked_on_mr_id UUID NULL REFERENCES merge_request(id) ON DELETE SET NULL;
CREATE INDEX merge_request_stacked_on_mr_id_idx ON merge_request (stacked_on_mr_id) WHERE stacked_on_mr_id IS NOT NULL;

--rollback DROP INDEX merge_request_stacked_on_mr_id_idx;
--rollback ALTER TABLE merge_request DROP COLUMN stacked_on_mr_id;
