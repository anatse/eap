--liquibase formatted sql

--changeset ai-author:0144-catalog-role-admission-repeats
-- One valid proposal proves little about a small model: it may write one every second time.
-- An admission now records how many checks the deployment had to pass and how many it did, and
-- it is granted only when it passed all of them (`agent-authored-proposal`, REQ-AAP-008).
ALTER TABLE catalog_role_admission
    ADD COLUMN required INTEGER NOT NULL DEFAULT 1 CHECK (required > 0),
    ADD COLUMN passed INTEGER NOT NULL DEFAULT 0 CHECK (passed >= 0);
UPDATE catalog_role_admission SET passed = 1 WHERE ok;

--rollback ALTER TABLE catalog_role_admission DROP COLUMN passed, DROP COLUMN required;
