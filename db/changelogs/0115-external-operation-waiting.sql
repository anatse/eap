--liquibase formatted sql

-- agent-work-continuity task 2.6 (REQ-AWC-006): a run whose next step
-- depends on an external operation's own outcome can save a checkpoint
-- and release its environment while waiting, rather than holding one
-- open for the whole wait. `waiting_external` is a new agent_run state
-- distinct from `waiting_feedback` (a reviewer's own verdict) and
-- `waiting_human` (a policy-gated approval) -- this wait has nothing to
-- do with a human decision, only with an external system's own timeline.
--changeset ai-author:0115-external-operation-waiting
ALTER TABLE agent_run DROP CONSTRAINT agent_run_status_check;
ALTER TABLE agent_run ADD CONSTRAINT agent_run_status_check
    CHECK (status IN ('created', 'running', 'waiting_feedback', 'waiting_human', 'waiting_external', 'completed', 'failed', 'cancelled', 'timed_out'));

-- Links this journal row to the one Agent Run (and the checkpoint it
-- should resume from) waiting on it, and carries the bounded
-- reconciliation schedule: `next_reconcile_at` is the backoff clock,
-- `reconcile_attempts` the retry counter, `reconcile_deadline_at` the
-- hard stop -- design.md's own "backoff, deadline и лимит повторов",
-- no exception, so a lost completion event can never turn into an
-- unbounded poll loop. `cancelled_at` stops *new* reconciliation
-- attempts without ever declaring the external operation itself
-- cancelled -- D3's own rule: "Отмена останавливает новые действия, но
-- не делает выполненный деплой отменённым."
ALTER TABLE external_operation ADD COLUMN waiting_run_id UUID REFERENCES agent_run(id) ON DELETE SET NULL;
ALTER TABLE external_operation ADD COLUMN waiting_checkpoint_id UUID REFERENCES agent_checkpoint(id) ON DELETE SET NULL;
ALTER TABLE external_operation ADD COLUMN reconcile_attempts INT NOT NULL DEFAULT 0;
ALTER TABLE external_operation ADD COLUMN next_reconcile_at TIMESTAMPTZ;
ALTER TABLE external_operation ADD COLUMN reconcile_deadline_at TIMESTAMPTZ;
ALTER TABLE external_operation ADD COLUMN cancelled_at TIMESTAMPTZ;

CREATE INDEX external_operation_due_idx ON external_operation (next_reconcile_at)
    WHERE waiting_run_id IS NOT NULL AND cancelled_at IS NULL AND status IN ('submitted', 'unknown');

--rollback DROP INDEX external_operation_due_idx;
--rollback ALTER TABLE external_operation DROP COLUMN cancelled_at;
--rollback ALTER TABLE external_operation DROP COLUMN reconcile_deadline_at;
--rollback ALTER TABLE external_operation DROP COLUMN next_reconcile_at;
--rollback ALTER TABLE external_operation DROP COLUMN reconcile_attempts;
--rollback ALTER TABLE external_operation DROP COLUMN waiting_checkpoint_id;
--rollback ALTER TABLE external_operation DROP COLUMN waiting_run_id;
--rollback ALTER TABLE agent_run DROP CONSTRAINT agent_run_status_check;
--rollback ALTER TABLE agent_run ADD CONSTRAINT agent_run_status_check CHECK (status IN ('created', 'running', 'waiting_feedback', 'waiting_human', 'completed', 'failed', 'cancelled', 'timed_out'));
