--liquibase formatted sql

--changeset ai-author:0207-catalog-role-admission-not-sent
-- ai-product-lifecycle-workbench REQ-PLW-021: `not_sent`, the diagnostic never reached the model because the deployment
-- budget refused the request (or its admission failed). It is not a verdict on the model, so it keeps `ok`, `required` and
-- `passed` of the standing admission of the same configuration, as `temporarily_unavailable` does.
ALTER TABLE catalog_role_admission DROP CONSTRAINT catalog_role_admission_status_check;
ALTER TABLE catalog_role_admission ADD CONSTRAINT catalog_role_admission_status_check
    CHECK (status IN ('admitted', 'refused', 'temporarily_unavailable', 'not_sent'));

--rollback UPDATE catalog_role_admission SET status = 'temporarily_unavailable' WHERE status = 'not_sent';
--rollback ALTER TABLE catalog_role_admission DROP CONSTRAINT catalog_role_admission_status_check;
--rollback ALTER TABLE catalog_role_admission ADD CONSTRAINT catalog_role_admission_status_check CHECK (status IN ('admitted', 'refused', 'temporarily_unavailable'));
