-- Persist Agent Run attempts and gate phase task completion on real Run evidence.
--changeset ai-author:0204-product-process-phase-attempts splitStatements:false
DROP TRIGGER product_process_phase_task_write ON agent_task;
DROP FUNCTION product_process_phase_on_task_write();
DROP INDEX product_process_phase_task_unique_idx;

CREATE FUNCTION product_process_phase_require_completed_run() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    latest_status TEXT;
BEGIN
    IF NEW.status = 'done' AND OLD.status IS DISTINCT FROM NEW.status
       AND EXISTS (SELECT 1 FROM product_process_phase_invocation WHERE agent_task_id = NEW.id) THEN
        SELECT run.status INTO latest_status
          FROM agent_run run
         WHERE run.agent_task_id = NEW.id
         ORDER BY run.created_at DESC, run.id DESC
         LIMIT 1;
        IF latest_status IS DISTINCT FROM 'completed' THEN
            RAISE EXCEPTION 'a process phase requires a completed Agent Run before its task can finish'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_phase_completed_run_required
BEFORE UPDATE OF status ON agent_task
FOR EACH ROW EXECUTE FUNCTION product_process_phase_require_completed_run();

CREATE FUNCTION product_process_phase_on_task_write() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status IS NOT DISTINCT FROM OLD.status THEN
        RETURN NEW;
    END IF;
    UPDATE product_process_phase_invocation phase
       SET status = CASE
               WHEN NEW.status = 'in_progress' THEN 'running'
               WHEN NEW.status = 'blocked' THEN 'waiting'
               WHEN NEW.status = 'done' THEN 'succeeded'
               WHEN NEW.status = 'cancelled' THEN 'cancelled'
               ELSE phase.status
           END,
           started_at = CASE WHEN NEW.status = 'in_progress' THEN COALESCE(phase.started_at, now()) ELSE phase.started_at END,
           finished_at = CASE WHEN NEW.status IN ('done', 'cancelled') THEN now() ELSE phase.finished_at END,
           reason = CASE WHEN NEW.status = 'cancelled' THEN 'phase task was cancelled'
                         WHEN NEW.status = 'blocked' THEN COALESCE(NEW.blocked_reason, 'phase task is waiting')
                         ELSE phase.reason END,
           result = CASE WHEN NEW.status = 'done' THEN COALESCE(
               (SELECT jsonb_build_object('run_id', run.id, 'outcome', run.outcome, 'summary', run.summary)
                  FROM agent_run run
                 WHERE run.agent_task_id = NEW.id AND run.status = 'completed'
                 ORDER BY run.created_at DESC, run.id DESC LIMIT 1),
               phase.result
           ) ELSE phase.result END,
           updated_at = now()
     WHERE phase.id = (
         SELECT current.id FROM product_process_phase_invocation current
          WHERE current.agent_task_id = NEW.id
          ORDER BY current.attempt_number DESC LIMIT 1
     );
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_phase_task_write
AFTER UPDATE OF status ON agent_task
FOR EACH ROW EXECUTE FUNCTION product_process_phase_on_task_write();

CREATE FUNCTION product_process_phase_on_run_insert() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    latest product_process_phase_invocation%ROWTYPE;
BEGIN
    IF NEW.agent_task_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT * INTO latest FROM product_process_phase_invocation
     WHERE agent_task_id = NEW.agent_task_id
     ORDER BY attempt_number DESC LIMIT 1 FOR UPDATE;
    IF NOT FOUND THEN
        RETURN NEW;
    END IF;
    IF latest.agent_run_id IS NULL THEN
        UPDATE product_process_phase_invocation
           SET agent_run_id = NEW.id,
               status = CASE WHEN NEW.status = 'running' THEN 'running' ELSE 'pending' END,
               started_at = CASE WHEN NEW.status = 'running' THEN COALESCE(started_at, now()) ELSE started_at END,
               updated_at = now()
         WHERE id = latest.id;
    ELSE
        INSERT INTO product_process_phase_invocation
            (execution_id, stage_id, visit_number, phase, phase_order, attempt_number, status,
             resolved_profile_id, resolved_profile_version, resolved_skillsets, input,
             agent_task_id, agent_run_id, reason, started_at)
        VALUES (latest.execution_id, latest.stage_id, latest.visit_number, latest.phase, latest.phase_order,
                latest.attempt_number + 1, CASE WHEN NEW.status = 'running' THEN 'running' ELSE 'pending' END,
                latest.resolved_profile_id, latest.resolved_profile_version, latest.resolved_skillsets, latest.input,
                NEW.agent_task_id, NEW.id, 'retry preserves the original phase pins',
                CASE WHEN NEW.status = 'running' THEN now() ELSE NULL END);
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_phase_run_created
AFTER INSERT ON agent_run
FOR EACH ROW EXECUTE FUNCTION product_process_phase_on_run_insert();

CREATE FUNCTION product_process_phase_on_run_write() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status IS NOT DISTINCT FROM OLD.status THEN
        RETURN NEW;
    END IF;
    UPDATE product_process_phase_invocation phase
       SET status = CASE
               WHEN NEW.status = 'completed' AND task.status = 'done' THEN 'succeeded'
               WHEN NEW.status = 'completed' THEN 'waiting'
               WHEN NEW.status IN ('failed', 'timed_out') THEN 'failed'
               WHEN NEW.status = 'cancelled' THEN 'cancelled'
               WHEN NEW.status IN ('waiting_feedback', 'waiting_human') THEN 'waiting'
               WHEN NEW.status = 'running' THEN 'running'
               ELSE phase.status
           END,
           result = CASE WHEN NEW.status IN ('completed', 'failed', 'timed_out', 'cancelled')
               THEN jsonb_build_object('run_id', NEW.id, 'status', NEW.status, 'outcome', NEW.outcome, 'summary', NEW.summary)
               ELSE phase.result END,
           reason = CASE WHEN NEW.status IN ('failed', 'timed_out', 'cancelled') THEN COALESCE(NEW.summary, NEW.status)
                         ELSE phase.reason END,
           started_at = CASE WHEN NEW.status = 'running' THEN COALESCE(phase.started_at, now()) ELSE phase.started_at END,
           finished_at = CASE WHEN NEW.status IN ('completed', 'failed', 'timed_out', 'cancelled') THEN COALESCE(NEW.finished_at, now()) ELSE phase.finished_at END,
           updated_at = now()
      FROM agent_task task
     WHERE phase.agent_run_id = NEW.id
       AND task.id = phase.agent_task_id;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_phase_run_write
AFTER UPDATE OF status ON agent_run
FOR EACH ROW EXECUTE FUNCTION product_process_phase_on_run_write();

--rollback DROP TRIGGER product_process_phase_run_write ON agent_run;
--rollback DROP FUNCTION product_process_phase_on_run_write();
--rollback DROP TRIGGER product_process_phase_run_created ON agent_run;
--rollback DROP FUNCTION product_process_phase_on_run_insert();
--rollback DROP TRIGGER product_process_phase_task_write ON agent_task;
--rollback DROP FUNCTION product_process_phase_on_task_write();
--rollback DROP TRIGGER product_process_phase_completed_run_required ON agent_task;
--rollback DROP FUNCTION product_process_phase_require_completed_run();
--rollback CREATE UNIQUE INDEX product_process_phase_task_unique_idx ON product_process_phase_invocation (agent_task_id) WHERE agent_task_id IS NOT NULL;
