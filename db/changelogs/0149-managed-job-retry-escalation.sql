--liquibase formatted sql

-- Agent Coding Iteration 3.2: preserve per-profile retry position and the
-- bounded escalation level across controller restarts.

--changeset ai-author:0149-managed-job-retry-escalation
ALTER TABLE managed_job_retry
    ADD COLUMN profile_attempt INTEGER NOT NULL DEFAULT 1 CHECK (profile_attempt > 0),
    ADD COLUMN escalation_level INTEGER NOT NULL DEFAULT 0 CHECK (escalation_level >= 0),
    ADD COLUMN root_profile_id TEXT NOT NULL DEFAULT '',
    ADD COLUMN root_profile_version INTEGER NOT NULL DEFAULT 1 CHECK (root_profile_version > 0);

UPDATE managed_job_retry retry
   SET root_profile_id = intent.profile_id,
       root_profile_version = intent.profile_version
  FROM managed_job_intent intent
 WHERE intent.id = retry.intent_id;

ALTER TABLE managed_job_retry
    ALTER COLUMN root_profile_id DROP DEFAULT,
    ALTER COLUMN root_profile_version DROP DEFAULT;

--rollback ALTER TABLE managed_job_retry DROP COLUMN root_profile_version, DROP COLUMN root_profile_id, DROP COLUMN escalation_level, DROP COLUMN profile_attempt;
