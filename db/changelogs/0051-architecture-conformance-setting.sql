--liquibase formatted sql

-- Phase 8, 8d-4c (plan §11.5: "своя минимальная настройка блокировки" --
-- its own minimal blocking setting). Deliberately its own tiny table, not
-- a column on `branch_protection`: the plan's own first instinct (§8.3)
-- was to fold this into a future org->repo-inheriting moderation setting
-- ("item 6") alongside `required_approvals`, but that inheritance
-- mechanism doesn't exist anywhere in this codebase yet, and blocking on
-- it would block this task on speculative infrastructure. This table is
-- the honest, minimal thing that can ship today: one row per repo, one
-- boolean, no inheritance -- real, separate work if org-level inheritance
-- is ever built (`tasks/phase-8-context.md`'s 2026-08-25 8d-4c entry).
--
-- Absence of a row means "not blocking" -- the same safe default plan
-- §8.3 requires (a first real run against an existing codebase is
-- expected to surface many findings; blocking-by-default would stop all
-- merges the day this feature turns on).

--changeset ai-author:0051-architecture-conformance-setting
CREATE TABLE architecture_conformance_setting (
    repo_id UUID PRIMARY KEY REFERENCES repository(id) ON DELETE CASCADE,
    blocking BOOLEAN NOT NULL DEFAULT false
);

--rollback DROP TABLE architecture_conformance_setting;
