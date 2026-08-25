--liquibase formatted sql

-- Phase 8, 8c-5. `arch_source.parse_error`'s own sibling for the
-- inventory side: a broken inventory file on push is accepted, not
-- rejected (the same §8.15/`1a-I2` discipline applied to a different
-- file), and its own environment's previous `deployment_unit` rows stay
-- untouched -- `2-E6`. The error needs somewhere to live that isn't
-- `deployment_unit` itself (a parse failure means there may be *no* rows
-- to attach it to, and the error is a fact about the *file*, covering
-- every service it declares, not any one deployment unit).

--changeset ai-author:0049-environment-import-error
ALTER TABLE environment ADD COLUMN last_import_error TEXT;

--rollback ALTER TABLE environment DROP COLUMN last_import_error;
