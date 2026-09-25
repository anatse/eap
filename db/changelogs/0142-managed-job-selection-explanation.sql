--liquibase formatted sql

--changeset ai-author:0142-managed-job-selection-explanation
-- Why the controller chose this profile for the intent (`agent-profile-readiness`): the
-- selected profile and version, and what was passed over. It is part of the intent, so a
-- retry keeps the reasoning that reserved the profile.
ALTER TABLE managed_job_intent
    ADD COLUMN selection_explanation JSONB NOT NULL DEFAULT '{}'::jsonb;

--rollback ALTER TABLE managed_job_intent DROP COLUMN selection_explanation;
