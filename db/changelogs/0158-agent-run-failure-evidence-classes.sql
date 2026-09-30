--liquibase formatted sql

--changeset ai-author:0158-agent-run-failure-evidence-classes
-- agent-coding-iteration ACI28 (REQ-ACI-011, REQ-ACI-015): two classes for the task's evidence test.
-- `test_not_red`: the test the attempt wrote was not seen failing before the edit. `evidence_invalid`:
-- a scenario's declared check ran no test at all on the base commit.
ALTER TABLE agent_run_failure DROP CONSTRAINT agent_run_failure_class_check;
ALTER TABLE agent_run_failure ADD CONSTRAINT agent_run_failure_class_check CHECK (class IN (
    'no_edit', 'invalid_call', 'plan_invalid', 'compile_error', 'test_failed', 'stuck', 'unclear_task', 'task_too_large',
    'test_not_red', 'evidence_invalid'
));

--rollback ALTER TABLE agent_run_failure DROP CONSTRAINT agent_run_failure_class_check;
--rollback ALTER TABLE agent_run_failure ADD CONSTRAINT agent_run_failure_class_check CHECK (class IN ('no_edit', 'invalid_call', 'plan_invalid', 'compile_error', 'test_failed', 'stuck', 'unclear_task', 'task_too_large'));
