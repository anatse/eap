--liquibase formatted sql

-- UI-8a (user-reported, `tasks/errors.md`, 2026-08-17): a matched task
-- reference ("ACME-123") had no way to become a real link -- the org
-- that configures a `task_reference_pattern` knows its own tracker's URL
-- shape (e.g. `https://acme.atlassian.net/browse/{ref}`) but had nowhere
-- to record it. `url_template` is nullable: existing patterns predate
-- this column and matched references from them simply resolve to no
-- `url` (never a broken link built from a template that was never
-- configured), the same "a fact without a value yet, not a failure"
-- reasoning `0019`'s own `resolved_title` column already established for
-- this same table family.

--changeset ai-author:0030-task-reference-pattern-url-template
ALTER TABLE task_reference_pattern ADD COLUMN url_template TEXT;

--rollback ALTER TABLE task_reference_pattern DROP COLUMN url_template;
