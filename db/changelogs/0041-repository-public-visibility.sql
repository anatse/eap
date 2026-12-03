--liquibase formatted sql

-- NF-36 (`tasks/new_features_plan.md`, §3.1): admits the third
-- `visibility` value `0033-repository-visibility-and-archived-at.sql`
-- deliberately withheld until a real anonymous-read path existed to
-- differentiate it from `internal` -- that path now exists
-- (`Authorizer::enforce_anonymous`, `apps/server::authn::authenticate_or_anonymous`).
-- Postgres has no `ALTER ... CHECK` in place; a `CHECK` constraint is
-- dropped and recreated with the widened value list, same shape any
-- future fourth value would need too.
--
-- No data migration: every existing row is `private`/`internal` already
-- (the column's own `NOT NULL DEFAULT 'private'`), so widening the
-- constraint changes what a *future* write may set, never what a
-- pre-existing row already holds.

--changeset ai-author:0041-repository-public-visibility
ALTER TABLE repository DROP CONSTRAINT repository_visibility_check;
ALTER TABLE repository ADD CONSTRAINT repository_visibility_check
  CHECK (visibility IN ('private', 'internal', 'public'));

--rollback ALTER TABLE repository DROP CONSTRAINT repository_visibility_check;
--rollback ALTER TABLE repository ADD CONSTRAINT repository_visibility_check CHECK (visibility IN ('private', 'internal'));
