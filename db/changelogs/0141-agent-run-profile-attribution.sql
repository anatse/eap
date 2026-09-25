--liquibase formatted sql

--changeset ai-author:0141-agent-run-profile-attribution
-- The profile slug is the stable agent principal. Pin each managed run to the
-- exact immutable catalog version and retain the acting human in `subject`.
ALTER TABLE agent_run
    ADD COLUMN profile_id TEXT,
    ADD COLUMN profile_version INTEGER,
    ADD CONSTRAINT agent_run_profile_version_pair_check CHECK (
        (profile_id IS NULL AND profile_version IS NULL)
        OR (profile_id IS NOT NULL AND profile_version IS NOT NULL AND profile_version > 0)
    );

CREATE INDEX agent_run_profile_idx ON agent_run (profile_id, profile_version, created_at DESC)
    WHERE profile_id IS NOT NULL;

--rollback DROP INDEX agent_run_profile_idx;
--rollback ALTER TABLE agent_run DROP CONSTRAINT agent_run_profile_version_pair_check;
--rollback ALTER TABLE agent_run DROP COLUMN profile_version, DROP COLUMN profile_id;
