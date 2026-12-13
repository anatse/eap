--liquibase formatted sql

-- SDEL L2 (REQ-SDEL-001, design D-01): the classification of a change,
-- separate from repository_change.kind. Historical rows keep the default
-- `functional`: everything adopted before the column existed was specified
-- by a normative delta.
-- Renumbered from 0266 to 0267 before first application: master took 0266
-- for an AI-review changelog while this branch was open.

--changeset ai-author:0267-sdel-change-class
ALTER TABLE spec_change
    ADD COLUMN change_class TEXT NOT NULL DEFAULT 'functional'
        CHECK (change_class IN ('functional', 'implementation_correction', 'technical_improvement', 'operational'));
