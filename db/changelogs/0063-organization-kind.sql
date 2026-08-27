--liquibase formatted sql

-- Phase 9, task 9a-0 (`tasks/phase-9-context.md` decision D1): replaces
-- `organization.is_project` with a typed node kind. `is_project` was
-- already an implicit discriminator -- `architecture_doc` right next to
-- it only ever made sense on a node marked `is_project = true` -- and
-- Phase 9 needs to add more such System-only properties. A boolean
-- cannot carry that; a third state (`GROUP`, a plain department/grouping
-- node, indistinguishable from `ORGANIZATION` today) is explicitly not
-- introduced here either -- both existing shapes keep meaning exactly
-- what they meant before, just spelled as `kind` instead of `is_project
-- = false`.
--
-- `SYSTEM` is what the old `is_project = true` meant: a node that owns
-- specs and, later, cross-repository composition (`system_repository`,
-- 9a-1). The backfill is the whole point of this migration -- every
-- existing project-marked org must come back as `SYSTEM`, not silently
-- regress to a plain `ORGANIZATION`.

--changeset ai-author:0063-organization-kind
ALTER TABLE organization ADD COLUMN kind TEXT NOT NULL DEFAULT 'ORGANIZATION' CHECK (kind IN ('ORGANIZATION', 'GROUP', 'SYSTEM'));

UPDATE organization SET kind = 'SYSTEM' WHERE is_project;

ALTER TABLE organization DROP COLUMN is_project;

--rollback ALTER TABLE organization ADD COLUMN is_project BOOLEAN NOT NULL DEFAULT false;
--rollback UPDATE organization SET is_project = true WHERE kind = 'SYSTEM';
--rollback ALTER TABLE organization DROP COLUMN kind;
