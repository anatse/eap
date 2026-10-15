--liquibase formatted sql

--changeset ai-author:0210-agent-run-one-managed-child
-- ai-product-lifecycle-workbench REQ-PLW-018 (D18), 4.49: one parent Run gets at most one managed continuation. Today this holds only
-- indirectly, through UNIQUE (intent_id, attempt) of managed_job_retry. parent_run_id is also the lineage of runs driven by hand
-- (several `codex` children of one parent exist), so the rule is scoped to managed runs: a partial unique index, the user's choice
-- of 2026-10-15.
CREATE UNIQUE INDEX agent_run_one_managed_child_per_parent ON agent_run (parent_run_id)
    WHERE parent_run_id IS NOT NULL AND harness = 'managed';

--rollback DROP INDEX IF EXISTS agent_run_one_managed_child_per_parent;
