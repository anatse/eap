--liquibase formatted sql

-- Task 1.7 of openspec/changes/cross-repo-change-set (design.md, decision
-- Р5 as amended): preserves the order in which `scope.yaml` lists a
-- change's implementation repositories.
--
-- **Why the projection needs this at all.** The importer already reads
-- `scope.yaml` into an ordered list, but `repository_change` had no
-- ordering column, so that order was discarded the moment it was stored
-- and readers fell back to `ORDER BY repo_id` -- a UUID ordering, which is
-- deterministic but arbitrary and unrelated to anything the author wrote.
-- A coordinated merge walks repositories in order and stops at the first
-- failure, so "which repository is attempted first" is visible behaviour,
-- not an implementation detail: with UUID ordering it would differ per
-- deployment for the same declared change, and an author who deliberately
-- listed a shared library before its consumers would find that intent
-- silently ignored.
--
-- `DEFAULT 0` keeps existing rows valid; the importer overwrites `position`
-- for every repository on the next import of that change, so a projection
-- built before this migration corrects itself without a backfill.
--changeset ai-author:0093-repository-change-position
ALTER TABLE repository_change ADD COLUMN position INT NOT NULL DEFAULT 0;

--rollback ALTER TABLE repository_change DROP COLUMN position;
