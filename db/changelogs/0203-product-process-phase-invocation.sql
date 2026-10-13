-- REQ-PLW-010/012/013: durable, version-pinned invocation phases per stage visit.
--changeset ai-author:0203-product-process-phase-invocation
CREATE TABLE product_process_phase_invocation (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    execution_id UUID NOT NULL REFERENCES product_process_execution (id) ON DELETE CASCADE,
    stage_id TEXT NOT NULL,
    visit_number INTEGER NOT NULL CHECK (visit_number > 0),
    phase TEXT NOT NULL CHECK (phase IN ('before', 'main', 'after')),
    phase_order INTEGER NOT NULL CHECK (phase_order >= 0),
    attempt_number INTEGER NOT NULL DEFAULT 1 CHECK (attempt_number > 0),
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'running', 'waiting', 'succeeded', 'failed', 'cancelled')),
    resolved_profile_id TEXT,
    resolved_profile_version INTEGER CHECK (resolved_profile_version IS NULL OR resolved_profile_version > 0),
    resolved_skillsets JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(resolved_skillsets) = 'array'),
    input JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(input) = 'object'),
    result JSONB CHECK (result IS NULL OR jsonb_typeof(result) = 'object'),
    agent_task_id UUID REFERENCES agent_task (id) ON DELETE SET NULL,
    agent_run_id UUID REFERENCES agent_run (id) ON DELETE SET NULL,
    reason TEXT NOT NULL DEFAULT '',
    started_at TIMESTAMPTZ,
    finished_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (execution_id, stage_id, visit_number, phase, phase_order, attempt_number)
);

CREATE UNIQUE INDEX product_process_phase_task_unique_idx
    ON product_process_phase_invocation (agent_task_id) WHERE agent_task_id IS NOT NULL;
CREATE UNIQUE INDEX product_process_phase_run_unique_idx
    ON product_process_phase_invocation (agent_run_id) WHERE agent_run_id IS NOT NULL;
CREATE INDEX product_process_phase_current_idx
    ON product_process_phase_invocation (execution_id, stage_id, visit_number, phase_order, attempt_number);

CREATE FUNCTION product_process_phase_on_task_write() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status IS NOT DISTINCT FROM OLD.status THEN
        RETURN NEW;
    END IF;
    UPDATE product_process_phase_invocation phase
       SET status = CASE NEW.status
               WHEN 'in_progress' THEN 'running'
               WHEN 'done' THEN 'succeeded'
               WHEN 'cancelled' THEN 'cancelled'
               ELSE phase.status
           END,
           agent_run_id = COALESCE(
               (SELECT run.id FROM agent_run run WHERE run.agent_task_id = NEW.id ORDER BY run.created_at DESC LIMIT 1),
               phase.agent_run_id
           ),
           started_at = CASE WHEN NEW.status = 'in_progress' THEN COALESCE(phase.started_at, now()) ELSE phase.started_at END,
           finished_at = CASE WHEN NEW.status IN ('done', 'cancelled') THEN now() ELSE phase.finished_at END,
           reason = CASE WHEN NEW.status = 'cancelled' THEN 'phase task was cancelled' ELSE phase.reason END,
           updated_at = now()
     WHERE phase.agent_task_id = NEW.id;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_phase_task_write
AFTER UPDATE OF status ON agent_task
FOR EACH ROW EXECUTE FUNCTION product_process_phase_on_task_write();

--rollback DROP TRIGGER product_process_phase_task_write ON agent_task;
--rollback DROP FUNCTION product_process_phase_on_task_write();
--rollback DROP INDEX product_process_phase_current_idx;
--rollback DROP INDEX product_process_phase_run_unique_idx;
--rollback DROP INDEX product_process_phase_task_unique_idx;
--rollback DROP TABLE product_process_phase_invocation;
