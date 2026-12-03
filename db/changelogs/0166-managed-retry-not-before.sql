--liquibase formatted sql

--changeset ai-author:0166-managed-retry-not-before
-- agent-coding-iteration REQ-ACI-011: a retry reserved after `provider_unavailable` waits. `not_before` is the time
-- before which the controller's due list leaves the retry out, so the next attempt does not hit the same wall
-- (a daily rate limit, no credits) and burn the profile's attempts at once. NULL: due as soon as it is reserved.
ALTER TABLE managed_job_retry ADD COLUMN not_before TIMESTAMPTZ;

--rollback ALTER TABLE managed_job_retry DROP COLUMN not_before;
