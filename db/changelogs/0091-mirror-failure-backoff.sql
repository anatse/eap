--liquibase formatted sql

-- Persist scheduler failure state so a process restart cannot turn an
-- unavailable upstream into a fresh hot retry loop. The scheduler computes
-- the actual delay from operator-configured backoff settings; this column is
-- only durable state, not a hidden production policy.
--changeset ai-author:0091-mirror-failure-backoff
ALTER TABLE mirror_config
    ADD COLUMN consecutive_failures INTEGER NOT NULL DEFAULT 0
        CHECK (consecutive_failures >= 0);

--rollback ALTER TABLE mirror_config DROP COLUMN consecutive_failures;
