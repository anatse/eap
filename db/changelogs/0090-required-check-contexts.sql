--liquibase formatted sql

-- Pilot Track PT-7: make required CI checks an explicit branch-policy
-- contract. Empty keeps the pre-existing behavior of aggregating all
-- reported checks; non-empty names the only contexts the Merge Gate must
-- require.
--changeset ai-author:0090-required-check-contexts
ALTER TABLE branch_protection
    ADD COLUMN required_check_contexts TEXT[] NOT NULL DEFAULT '{}';

ALTER TABLE org_branch_protection_default
    ADD COLUMN required_check_contexts TEXT[] NOT NULL DEFAULT '{}';

--rollback ALTER TABLE org_branch_protection_default DROP COLUMN required_check_contexts;
--rollback ALTER TABLE branch_protection DROP COLUMN required_check_contexts;
