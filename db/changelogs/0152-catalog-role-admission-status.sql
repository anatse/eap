--liquibase formatted sql

--changeset ai-author:0152-catalog-role-admission-status
-- Distinguish an incapable model from a provider outage. A temporary probe failure
-- must not erase an admission that already passed for this exact configuration.
ALTER TABLE catalog_role_admission
    ADD COLUMN status TEXT NOT NULL DEFAULT 'refused'
        CHECK (status IN ('admitted', 'refused', 'temporarily_unavailable'));
UPDATE catalog_role_admission SET status = CASE WHEN ok THEN 'admitted' ELSE 'refused' END;

--rollback ALTER TABLE catalog_role_admission DROP COLUMN status;
