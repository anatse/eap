--liquibase formatted sql

--changeset ai-author:0206-agent-run-failure-request-too-large
-- ai-product-lifecycle-workbench REQ-PLW-020: `request_too_large`, the model request of the attempt needs more tokens than the
-- whole token limit of its deployment. An empty window never admits it and a new attempt builds the same request, so the
-- chain stops with the numbers instead of spending attempts.
ALTER TABLE agent_run_failure DROP CONSTRAINT agent_run_failure_class_check;
ALTER TABLE agent_run_failure ADD CONSTRAINT agent_run_failure_class_check CHECK (class IN (
    'no_edit', 'invalid_call', 'plan_invalid', 'compile_error', 'test_failed', 'stuck', 'unclear_task', 'task_too_large',
    'test_not_red', 'evidence_invalid', 'provider_unavailable', 'request_too_large'
));

--rollback ALTER TABLE agent_run_failure DROP CONSTRAINT agent_run_failure_class_check;
--rollback ALTER TABLE agent_run_failure ADD CONSTRAINT agent_run_failure_class_check CHECK (class IN ('no_edit', 'invalid_call', 'plan_invalid', 'compile_error', 'test_failed', 'stuck', 'unclear_task', 'task_too_large', 'test_not_red', 'evidence_invalid', 'provider_unavailable'));
