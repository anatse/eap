--liquibase formatted sql

-- ai-product-lifecycle-workbench task 2.3: append-only Delivery stage state
-- transitions, synchronized inside the transaction that writes their source.
-- The fixed adapter projection deliberately does not dispatch work.
--changeset ai-author:0179-product-process-delivery-visits splitStatements:false
CREATE TABLE product_process_stage_visit (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    execution_id UUID NOT NULL REFERENCES product_process_execution(id) ON DELETE CASCADE,
    stage_id TEXT NOT NULL,
    visit_number INTEGER NOT NULL CHECK (visit_number > 0),
    event_number INTEGER NOT NULL CHECK (event_number > 0),
    event_type TEXT NOT NULL CHECK (event_type IN ('entered', 'state_changed')),
    from_state TEXT CHECK (from_state IN ('not_started', 'running', 'waiting', 'succeeded', 'failed', 'skipped', 'cancelled', 'unknown')),
    state TEXT NOT NULL CHECK (state IN ('not_started', 'running', 'waiting', 'succeeded', 'failed', 'skipped', 'cancelled', 'unknown')),
    reason TEXT NOT NULL,
    source_kind TEXT NOT NULL,
    source_ref TEXT,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (execution_id, stage_id, visit_number, event_number)
);

CREATE INDEX product_process_stage_visit_history_idx
    ON product_process_stage_visit (execution_id, stage_id, visit_number, event_number);

CREATE FUNCTION record_product_process_stage_visit(
    p_execution_id UUID,
    p_stage_id TEXT,
    p_state TEXT,
    p_reason TEXT,
    p_source_kind TEXT,
    p_source_ref TEXT
) RETURNS VOID LANGUAGE plpgsql AS $$
DECLARE
    v_last_state TEXT;
    v_visit_number INTEGER;
    v_event_number INTEGER;
    v_event_type TEXT;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended(p_execution_id::text || ':' || p_stage_id, 0));
    SELECT state, visit_number, event_number
      INTO v_last_state, v_visit_number, v_event_number
      FROM product_process_stage_visit
     WHERE execution_id = p_execution_id AND stage_id = p_stage_id
     ORDER BY visit_number DESC, event_number DESC
     LIMIT 1;

    IF NOT FOUND THEN
        v_visit_number := 1;
        v_event_number := 1;
        v_event_type := 'entered';
    ELSIF v_last_state = p_state THEN
        RETURN;
    ELSIF v_last_state IN ('succeeded', 'failed', 'skipped', 'cancelled')
       AND p_state IN ('running', 'waiting') THEN
        v_visit_number := v_visit_number + 1;
        v_event_number := 1;
        v_event_type := 'entered';
    ELSE
        v_event_number := v_event_number + 1;
        v_event_type := 'state_changed';
    END IF;

    INSERT INTO product_process_stage_visit
        (execution_id, stage_id, visit_number, event_number, event_type, from_state, state, reason, source_kind, source_ref)
    VALUES
        (p_execution_id, p_stage_id, v_visit_number, v_event_number, v_event_type, v_last_state, p_state, p_reason, p_source_kind, p_source_ref);
END;
$$;

CREATE FUNCTION product_process_delivery_observation(
    p_execution_id UUID,
    p_stage_id TEXT,
    p_adapter TEXT
) RETURNS TABLE(state TEXT, reason TEXT) LANGUAGE plpgsql AS $$
DECLARE
    v_repo UUID;
    v_change UUID;
    v_spec_change UUID;
    v_count BIGINT;
    v_active BIGINT;
    v_waiting BIGINT;
    v_runs BIGINT;
    v_artifacts BIGINT;
    v_pending BIGINT;
    v_failed BIGINT;
    v_latest_status TEXT;
    v_desired JSONB;
    v_actual JSONB;
BEGIN
    SELECT e.repo_id, e.repository_change_id, rc.spec_change_id
      INTO v_repo, v_change, v_spec_change
      FROM product_process_execution e
      JOIN repository_change rc ON rc.id = e.repository_change_id AND rc.repo_id = e.repo_id
     WHERE e.id = p_execution_id;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'unknown'::TEXT, 'product-process execution has no repository change'::TEXT;
        RETURN;
    END IF;

    IF p_adapter = 'approved_specification' THEN
        IF EXISTS (SELECT 1 FROM spec_execution_plan p WHERE p.spec_change_id = v_spec_change) THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, 'an approved specification execution plan exists'::TEXT;
        ELSE
            RETURN QUERY SELECT 'not_started'::TEXT, 'no approved specification execution plan exists'::TEXT;
        END IF;
        RETURN;
    ELSIF p_adapter = 'task_plan' THEN
        SELECT count(*) INTO v_count FROM agent_task t WHERE t.repository_change_id = v_change;
        IF v_count > 0 THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, format('%s change tasks are available', v_count);
        ELSE
            RETURN QUERY SELECT 'not_started'::TEXT, 'the change has no task plan yet';
        END IF;
        RETURN;
    ELSIF p_adapter = 'managed_coding_chain' THEN
        SELECT count(DISTINCT t.id), count(r.id),
               count(*) FILTER (WHERE r.status IN ('created', 'running')),
               count(*) FILTER (WHERE r.status IN ('waiting_feedback', 'waiting_human'))
          INTO v_count, v_runs, v_active, v_waiting
          FROM agent_task t LEFT JOIN agent_run r ON r.agent_task_id = t.id
         WHERE t.repository_change_id = v_change;
        SELECT count(*) INTO v_artifacts FROM (
            SELECT t.merge_request_id AS id FROM agent_task t WHERE t.repository_change_id = v_change AND t.merge_request_id IS NOT NULL
            UNION
            SELECT p.merge_request_id AS id FROM agent_provenance p WHERE p.repository_change_id = v_change AND p.merge_request_id IS NOT NULL
        ) linked;
        IF v_artifacts > 0 THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, format('%s linked merge request(s) provide coding output', v_artifacts);
        ELSIF v_active > 0 THEN
            RETURN QUERY SELECT 'running'::TEXT, format('%s coding attempt(s) are active', v_active);
        ELSIF v_waiting > 0 THEN
            RETURN QUERY SELECT 'waiting'::TEXT, format('%s coding attempt(s) await a person or system', v_waiting);
        ELSIF v_count = 0 THEN
            RETURN QUERY SELECT 'not_started'::TEXT, 'the change has no coding tasks yet';
        ELSIF v_runs > 0 THEN
            RETURN QUERY SELECT 'unknown'::TEXT, 'terminal attempts have no linked merge-request evidence';
        ELSE
            RETURN QUERY SELECT 'waiting'::TEXT, format('%s coding task(s) have no linked attempt yet', v_count);
        END IF;
        RETURN;
    ELSIF p_adapter = 'checks' THEN
        SELECT count(DISTINCT p.commit_sha), count(c.id),
               count(*) FILTER (WHERE c.status IN ('queued', 'in_progress')),
               count(*) FILTER (WHERE c.status = 'completed' AND c.conclusion IS DISTINCT FROM 'success')
          INTO v_artifacts, v_count, v_pending, v_failed
          FROM agent_provenance p
          LEFT JOIN mr_status_check c ON c.repo_id = p.repo_id AND c.sha = p.commit_sha
         WHERE p.repository_change_id = v_change AND p.commit_sha IS NOT NULL;
        IF v_count = 0 AND v_artifacts > 0 THEN
            RETURN QUERY SELECT 'waiting'::TEXT, 'linked code has no check result yet'::TEXT;
        ELSIF v_count = 0 THEN
            RETURN QUERY SELECT 'not_started'::TEXT, 'no linked code SHA has a check result'::TEXT;
        ELSIF v_pending > 0 THEN
            RETURN QUERY SELECT 'running'::TEXT, format('%s check(s) are queued or running', v_pending);
        ELSIF v_failed > 0 THEN
            RETURN QUERY SELECT 'failed'::TEXT, format('%s check(s) did not conclude successfully', v_failed);
        ELSIF NOT EXISTS (
            SELECT 1 FROM agent_provenance p JOIN mr_status_check c ON c.repo_id = p.repo_id AND c.sha = p.commit_sha
             WHERE p.repository_change_id = v_change AND p.commit_sha IS NOT NULL
               AND (c.status <> 'completed' OR c.conclusion IS DISTINCT FROM 'success')
        ) THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, format('%s check result(s) on linked code concluded successfully', v_count);
        ELSE
            RETURN QUERY SELECT 'unknown'::TEXT, 'check evidence is incomplete'::TEXT;
        END IF;
        RETURN;
    ELSIF p_adapter = 'dev_verification' THEN
        SELECT d.status, d.desired_versions, d.actual_versions
          INTO v_latest_status, v_desired, v_actual
          FROM dev_verification_session d
          JOIN spec_execution_plan p ON p.id = d.execution_plan_id
         WHERE p.spec_change_id = v_spec_change AND d.repo_id = v_repo
         ORDER BY d.updated_at DESC, d.id DESC LIMIT 1;
        IF NOT FOUND THEN
            RETURN QUERY SELECT 'not_started'::TEXT, 'no Dev verification exists for this change'::TEXT;
        ELSIF v_latest_status IN ('queued', 'submitted', 'running') THEN
            RETURN QUERY SELECT 'running'::TEXT, format('Dev verification is %s', v_latest_status);
        ELSIF v_latest_status = 'succeeded' AND v_actual IS NOT NULL AND v_actual = v_desired THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, 'the Dev stand reported the requested versions'::TEXT;
        ELSIF v_latest_status IN ('failed', 'contaminated') THEN
            RETURN QUERY SELECT 'failed'::TEXT, format('Dev verification is %s', v_latest_status);
        ELSE
            RETURN QUERY SELECT 'unknown'::TEXT, format('Dev verification is %s and its versions are not proven to match', v_latest_status);
        END IF;
        RETURN;
    ELSE
        RETURN QUERY SELECT 'unknown'::TEXT, format('adapter %s has no state projection in task 2.3', p_adapter);
    END IF;
END;
$$;

CREATE FUNCTION refresh_product_process_delivery(p_change UUID, p_source_kind TEXT, p_source_ref TEXT)
RETURNS VOID LANGUAGE plpgsql AS $$
DECLARE
    v_execution RECORD;
    v_stage RECORD;
    v_state TEXT;
    v_reason TEXT;
BEGIN
    FOR v_execution IN
        SELECT e.id, e.definition FROM product_process_execution e WHERE e.repository_change_id = p_change
    LOOP
        FOR v_stage IN
            SELECT stage->>'id' AS id, stage->>'adapter' AS adapter
              FROM jsonb_array_elements(v_execution.definition->'stages') stage
             WHERE stage->>'track' = 'delivery'
        LOOP
            SELECT observation.state, observation.reason INTO v_state, v_reason
              FROM product_process_delivery_observation(v_execution.id, v_stage.id, v_stage.adapter) observation;
            PERFORM record_product_process_stage_visit(v_execution.id, v_stage.id, v_state, v_reason, p_source_kind, p_source_ref);
        END LOOP;
    END LOOP;
END;
$$;

CREATE FUNCTION product_process_stage_visit_on_execution_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM refresh_product_process_delivery(NEW.repository_change_id, 'execution', NEW.id::text);
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_stage_visit_execution_insert
AFTER INSERT ON product_process_execution
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_execution_insert();

CREATE FUNCTION product_process_stage_visit_on_task_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE v_change UUID;
BEGIN
    v_change := COALESCE(NEW.repository_change_id, OLD.repository_change_id);
    IF v_change IS NOT NULL THEN
        PERFORM refresh_product_process_delivery(v_change, 'task', COALESCE(NEW.id, OLD.id)::text);
    END IF;
    RETURN COALESCE(NEW, OLD);
END;
$$;

CREATE TRIGGER product_process_stage_visit_task_write
AFTER INSERT OR UPDATE OF status, merge_request_id OR DELETE ON agent_task
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_task_write();

CREATE FUNCTION product_process_stage_visit_on_run_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE v_change UUID; v_task UUID;
BEGIN
    v_change := COALESCE(NEW.repository_change_id, OLD.repository_change_id);
    v_task := COALESCE(NEW.agent_task_id, OLD.agent_task_id);
    IF v_change IS NULL AND v_task IS NOT NULL THEN
        SELECT repository_change_id INTO v_change FROM agent_task WHERE id = v_task;
    END IF;
    IF v_change IS NOT NULL THEN
        PERFORM refresh_product_process_delivery(v_change, 'attempt', COALESCE(NEW.id, OLD.id)::text);
    END IF;
    RETURN COALESCE(NEW, OLD);
END;
$$;

CREATE TRIGGER product_process_stage_visit_run_write
AFTER INSERT OR UPDATE OF status, outcome, agent_task_id, repository_change_id OR DELETE ON agent_run
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_run_write();

CREATE FUNCTION product_process_stage_visit_on_provenance_write() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF COALESCE(NEW.repository_change_id, OLD.repository_change_id) IS NOT NULL THEN
        PERFORM refresh_product_process_delivery(COALESCE(NEW.repository_change_id, OLD.repository_change_id), 'artifact', COALESCE(NEW.commit_sha, OLD.commit_sha, NEW.merge_request_id::text, OLD.merge_request_id::text));
    END IF;
    RETURN COALESCE(NEW, OLD);
END;
$$;

CREATE TRIGGER product_process_stage_visit_provenance_write
AFTER INSERT OR UPDATE OF commit_sha, merge_request_id, repository_change_id OR DELETE ON agent_provenance
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_provenance_write();

CREATE FUNCTION product_process_stage_visit_on_check_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE v_change UUID; v_sha TEXT;
BEGIN
    v_sha := COALESCE(NEW.sha, OLD.sha);
    FOR v_change IN SELECT DISTINCT p.repository_change_id FROM agent_provenance p
                    WHERE p.repo_id = COALESCE(NEW.repo_id, OLD.repo_id) AND p.commit_sha = v_sha AND p.repository_change_id IS NOT NULL
    LOOP
        PERFORM refresh_product_process_delivery(v_change, 'check', COALESCE(NEW.id, OLD.id)::text);
    END LOOP;
    RETURN COALESCE(NEW, OLD);
END;
$$;

CREATE TRIGGER product_process_stage_visit_check_write
AFTER INSERT OR UPDATE OF status, conclusion, sha OR DELETE ON mr_status_check
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_check_write();

CREATE FUNCTION product_process_stage_visit_on_dev_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE v_spec UUID; v_change UUID;
BEGIN
    SELECT spec_change_id INTO v_spec FROM spec_execution_plan WHERE id = COALESCE(NEW.execution_plan_id, OLD.execution_plan_id);
    FOR v_change IN SELECT id FROM repository_change WHERE spec_change_id = v_spec AND repo_id = COALESCE(NEW.repo_id, OLD.repo_id)
    LOOP
        PERFORM refresh_product_process_delivery(v_change, 'dev_verification', COALESCE(NEW.id, OLD.id)::text);
    END LOOP;
    RETURN COALESCE(NEW, OLD);
END;
$$;

CREATE TRIGGER product_process_stage_visit_dev_write
AFTER INSERT OR UPDATE OF status, actual_versions, desired_versions, execution_plan_id OR DELETE ON dev_verification_session
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_dev_write();

--rollback DROP TRIGGER product_process_stage_visit_dev_write ON dev_verification_session;
--rollback DROP FUNCTION product_process_stage_visit_on_dev_write();
--rollback DROP TRIGGER product_process_stage_visit_check_write ON mr_status_check;
--rollback DROP FUNCTION product_process_stage_visit_on_check_write();
--rollback DROP TRIGGER product_process_stage_visit_provenance_write ON agent_provenance;
--rollback DROP FUNCTION product_process_stage_visit_on_provenance_write();
--rollback DROP TRIGGER product_process_stage_visit_run_write ON agent_run;
--rollback DROP FUNCTION product_process_stage_visit_on_run_write();
--rollback DROP TRIGGER product_process_stage_visit_task_write ON agent_task;
--rollback DROP FUNCTION product_process_stage_visit_on_task_write();
--rollback DROP TRIGGER product_process_stage_visit_execution_insert ON product_process_execution;
--rollback DROP FUNCTION product_process_stage_visit_on_execution_insert();
--rollback DROP FUNCTION refresh_product_process_delivery(UUID, TEXT, TEXT);
--rollback DROP FUNCTION product_process_delivery_observation(UUID, TEXT, TEXT);
--rollback DROP FUNCTION record_product_process_stage_visit(UUID, TEXT, TEXT, TEXT, TEXT, TEXT);
--rollback DROP INDEX product_process_stage_visit_history_idx;
--rollback DROP TABLE product_process_stage_visit;
