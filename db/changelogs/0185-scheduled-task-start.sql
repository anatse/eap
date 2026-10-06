--liquibase formatted sql

--changeset ai-author:0185-scheduled-task-start
-- scheduled-task-start 1.1 (REQ-STS-001, REQ-STS-003): a task may start no earlier than `start_not_before`; the managed intent
-- reserved for it carries that time and the concurrency limit of its profile, so the lease can be gated by both without asking
-- the task or the catalog again. NULL on both means "as before": start at once, no limit recorded.
ALTER TABLE agent_task ADD COLUMN start_not_before TIMESTAMPTZ;
ALTER TABLE managed_job_intent ADD COLUMN start_not_before TIMESTAMPTZ;
ALTER TABLE managed_job_intent ADD COLUMN max_concurrency INTEGER CHECK (max_concurrency IS NULL OR max_concurrency > 0);

--rollback ALTER TABLE managed_job_intent DROP COLUMN max_concurrency;
--rollback ALTER TABLE managed_job_intent DROP COLUMN start_not_before;
--rollback ALTER TABLE agent_task DROP COLUMN start_not_before;
