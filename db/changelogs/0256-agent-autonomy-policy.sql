--liquibase formatted sql

-- S4 Agent Autonomy Policy (REQ-AAU-001): the selected mode is an inherited
-- setting, not an authorization grant. `autonomy_mode` on a row is that
-- level's default for lower levels; `autonomy_mandatory` makes the value a
-- ceiling lower levels cannot loosen. Repository/organization rows are the
-- existing inheritance targets; the deployment fallback stays strict.

--changeset ai-author:0256-agent-autonomy-policy
ALTER TABLE organization
    ADD COLUMN autonomy_mode TEXT,
    ADD COLUMN autonomy_mandatory BOOLEAN NOT NULL DEFAULT false,
    ADD CONSTRAINT organization_autonomy_mode
        CHECK (autonomy_mode IS NULL OR autonomy_mode IN ('strict_control', 'standard_engineering_autonomy'));

ALTER TABLE repository
    ADD COLUMN autonomy_mode TEXT,
    ADD COLUMN autonomy_mandatory BOOLEAN NOT NULL DEFAULT false,
    ADD CONSTRAINT repository_autonomy_mode
        CHECK (autonomy_mode IS NULL OR autonomy_mode IN ('strict_control', 'standard_engineering_autonomy'));

--rollback ALTER TABLE repository DROP CONSTRAINT repository_autonomy_mode, DROP COLUMN autonomy_mandatory, DROP COLUMN autonomy_mode;
--rollback ALTER TABLE organization DROP CONSTRAINT organization_autonomy_mode, DROP COLUMN autonomy_mandatory, DROP COLUMN autonomy_mode;
