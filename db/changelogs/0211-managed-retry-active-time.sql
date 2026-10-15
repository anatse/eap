ALTER TABLE managed_job_retry
    ADD COLUMN active_time_remaining_seconds BIGINT,
    ADD CONSTRAINT managed_job_retry_active_time_remaining_nonnegative
        CHECK (active_time_remaining_seconds IS NULL OR active_time_remaining_seconds >= 0);
