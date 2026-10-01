--liquibase formatted sql

--changeset ai-author:0165-agent-run-failure-provider-unavailable
-- agent-coding-iteration REQ-ACI-011: `provider_unavailable`, the attempt could not get an answer from its model
-- provider (no credits, a rate limit, a server error, silence): nothing the attempt did is wrong, so the chain
-- goes on with a new attempt instead of stopping unclassified as `job_failed`.
ALTER TABLE agent_run_failure DROP CONSTRAINT agent_run_failure_class_check;
ALTER TABLE agent_run_failure ADD CONSTRAINT agent_run_failure_class_check CHECK (class IN (
    'no_edit', 'invalid_call', 'plan_invalid', 'compile_error', 'test_failed', 'stuck', 'unclear_task', 'task_too_large',
    'test_not_red', 'evidence_invalid', 'provider_unavailable'
));

--rollback ALTER TABLE agent_run_failure DROP CONSTRAINT agent_run_failure_class_check;
--rollback ALTER TABLE agent_run_failure ADD CONSTRAINT agent_run_failure_class_check CHECK (class IN ('no_edit', 'invalid_call', 'plan_invalid', 'compile_error', 'test_failed', 'stuck', 'unclear_task', 'task_too_large', 'test_not_red', 'evidence_invalid'));
