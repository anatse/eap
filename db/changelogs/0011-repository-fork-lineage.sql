--liquibase formatted sql

-- P1-8: fork lineage metadata (ARCHITECTURE.md §4.6). `fork_parent_id` is
-- the repository this one was directly forked from; `fork_network_id` is
-- the root of the whole fork tree -- the same value for every repository
-- in one network, so "all forks in this network" is one indexed query
-- (`WHERE fork_network_id = $1`) instead of a recursive walk up
-- fork_parent_id chains. A non-fork repository (including a network
-- root) has both columns NULL.
--
-- Both reference `repository(id)` -- self-referential, since a fork's
-- parent and network root are themselves rows in this same table.
-- ON DELETE SET NULL rather than CASCADE: `repos.rs` (P0-4/P1-4) has never
-- exposed a repository delete, but if one is ever added, deleting a
-- network root should orphan its forks' lineage pointers, not cascade
-- into deleting every fork -- a fork is a real repository in its own
-- right once created, not merely an alias for its parent.

--changeset ai-author:0011-repository-fork-lineage
ALTER TABLE repository ADD COLUMN fork_parent_id UUID NULL REFERENCES repository(id) ON DELETE SET NULL;
ALTER TABLE repository ADD COLUMN fork_network_id UUID NULL REFERENCES repository(id) ON DELETE SET NULL;
CREATE INDEX repository_fork_network_id_idx ON repository (fork_network_id) WHERE fork_network_id IS NOT NULL;

--rollback DROP INDEX repository_fork_network_id_idx;
--rollback ALTER TABLE repository DROP COLUMN fork_network_id;
--rollback ALTER TABLE repository DROP COLUMN fork_parent_id;
