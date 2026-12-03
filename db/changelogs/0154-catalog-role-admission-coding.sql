--liquibase formatted sql

--changeset ai-author:0154-catalog-role-admission-coding
-- agent-coding-iteration (REQ-ACI-024): coding joins propose as an admissible role.
ALTER TABLE catalog_role_admission DROP CONSTRAINT catalog_role_admission_role_check;
ALTER TABLE catalog_role_admission ADD CONSTRAINT catalog_role_admission_role_check
    CHECK (role IN ('propose', 'coding'));

--rollback ALTER TABLE catalog_role_admission DROP CONSTRAINT catalog_role_admission_role_check; ALTER TABLE catalog_role_admission ADD CONSTRAINT catalog_role_admission_role_check CHECK (role IN ('propose'));
