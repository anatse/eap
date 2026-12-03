--liquibase formatted sql

-- Keep observations aligned with execution ownership; append corrections without rewriting history.
-- Preserve the previous functions so rollback restores their behavior and retains every visit.
--changeset ai-author:0182-product-process-execution-observation splitStatements:false
ALTER FUNCTION record_product_process_stage_visit(UUID, TEXT, TEXT, TEXT, TEXT, TEXT) RENAME TO record_product_process_stage_visit_before_0182;
ALTER FUNCTION product_process_delivery_observation(UUID, TEXT, TEXT) RENAME TO product_process_delivery_observation_before_0182;
ALTER FUNCTION product_process_stage_visit_on_mr_review() RENAME TO product_process_stage_visit_on_mr_review_before_0182;
ALTER FUNCTION resolve_product_process_specification_rework(UUID, TEXT, TEXT, UUID, UUID, TEXT, TIMESTAMPTZ) RENAME TO resolve_product_process_specification_rework_before_0182;
DROP TRIGGER product_process_stage_visit_mr_review ON mr_review;
CREATE FUNCTION product_process_linked_merge_requests(p_execution_id UUID)
RETURNS TABLE(id UUID) LANGUAGE sql STABLE AS $$
    SELECT mr.id FROM merge_request mr
    JOIN product_process_execution execution ON execution.id = p_execution_id AND mr.target_repo_id = execution.repo_id
    WHERE mr.id IN (
        SELECT task.merge_request_id FROM agent_task task WHERE task.product_process_execution_id = execution.id
        UNION
        SELECT provenance.merge_request_id FROM agent_provenance provenance JOIN agent_task task ON task.id = provenance.agent_task_id
         WHERE task.product_process_execution_id = execution.id AND provenance.repo_id = execution.repo_id
    );
$$;

CREATE FUNCTION product_process_stage_visit_on_acceptance() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE v_change UUID;
BEGIN
    IF TG_TABLE_NAME = 'repository_change_acceptance' THEN
        v_change := NEW.repository_change_id;
    ELSIF NEW.kind = 'request' AND NEW.payload->>'action' = 'acceptance' THEN
        v_change := coalesce(NEW.payload->>'repository_change_id', NEW.payload #>> '{payload,repository_change_id}')::uuid;
    END IF;
    IF v_change IS NOT NULL THEN
        PERFORM refresh_product_process_delivery(v_change, 'human_acceptance', NEW.id::text);
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_stage_visit_acceptance_record
AFTER INSERT ON repository_change_acceptance
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_acceptance();
CREATE TRIGGER product_process_stage_visit_acceptance_event
AFTER INSERT ON conversation_event
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_acceptance();

CREATE FUNCTION product_process_stage_visit_on_plan() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE v_change UUID;
BEGIN
    FOR v_change IN SELECT id FROM repository_change WHERE spec_change_id = NEW.spec_change_id LOOP
        PERFORM refresh_product_process_delivery(v_change, 'specification_plan', NEW.id::text);
    END LOOP;
    RETURN NEW;
END;
$$;
CREATE TRIGGER product_process_stage_visit_plan
AFTER INSERT OR UPDATE OF approved_intent_sha, approved_spec_sha ON spec_execution_plan
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_plan();
CREATE FUNCTION resolve_product_process_specification_rework(
    p_execution_id UUID,
    p_intent_sha TEXT,
    p_spec_sha TEXT,
    p_session_id UUID,
    p_approval_id UUID,
    p_approved_by TEXT,
    p_approved_at TIMESTAMPTZ
) RETURNS VOID LANGUAGE plpgsql AS $$
DECLARE
    v_pending BOOLEAN;
    v_rework_at TIMESTAMPTZ;
BEGIN
    SELECT EXISTS (
        SELECT 1 FROM product_process_stage_visit latest
         WHERE latest.execution_id = p_execution_id AND latest.stage_id = 'specification'
           AND latest.visit_number = (SELECT max(visit_number) FROM product_process_stage_visit WHERE execution_id = p_execution_id AND stage_id = 'specification')
           AND latest.event_number = (SELECT max(event_number) FROM product_process_stage_visit WHERE execution_id = p_execution_id AND stage_id = 'specification' AND visit_number = latest.visit_number)
           AND latest.state <> 'succeeded'
           AND EXISTS (
               SELECT 1 FROM product_process_stage_visit rework
                WHERE rework.execution_id = latest.execution_id AND rework.stage_id = latest.stage_id
                  AND rework.visit_number = latest.visit_number
                  AND rework.source_kind = 'mr_review'
                  AND rework.reason LIKE '%human_decision: specification_rework%'
           )
    ) INTO v_pending;
    IF NOT v_pending THEN
        RETURN;
    END IF;

    SELECT max(occurred_at) INTO v_rework_at
      FROM product_process_stage_visit
     WHERE execution_id = p_execution_id AND stage_id = 'specification'
       AND visit_number = (SELECT max(visit_number) FROM product_process_stage_visit WHERE execution_id = p_execution_id AND stage_id = 'specification')
       AND event_number = (SELECT max(event_number) FROM product_process_stage_visit WHERE execution_id = p_execution_id AND stage_id = 'specification' AND visit_number = (SELECT max(visit_number) FROM product_process_stage_visit WHERE execution_id = p_execution_id AND stage_id = 'specification'))
       AND source_kind = 'mr_review'
       AND reason LIKE '%human_decision: specification_rework%';
    IF p_approved_at <= v_rework_at THEN
        RETURN;
    END IF;

    -- The exact approved pair must belong to a fresh, positive result on this execution.
    -- Compare against its latest pre-rework version, so approving the old pair cannot bypass return.
    IF NOT EXISTS (
        SELECT 1 FROM product_process_discovery_result discovery
        JOIN product_process_execution execution ON execution.id = discovery.execution_id
        JOIN conversation_session session ON session.id = p_session_id AND session.repo_id = execution.repo_id
        WHERE discovery.execution_id = p_execution_id AND discovery.outcome = 'positive'
          AND discovery.intent_sha = p_intent_sha AND discovery.spec_sha = p_spec_sha
          AND discovery.created_at > v_rework_at
          AND discovery.sources @> jsonb_build_array(jsonb_build_object('kind', 'conversation_event', 'session_id', p_session_id::text))
          AND (discovery.intent_sha, discovery.spec_sha) IS DISTINCT FROM (
              SELECT (baseline.intent_sha, baseline.spec_sha) FROM product_process_discovery_result baseline
               WHERE baseline.execution_id = p_execution_id AND baseline.created_at < v_rework_at
               ORDER BY baseline.created_at DESC, baseline.id DESC LIMIT 1)
          AND EXISTS (SELECT 1 FROM product_process_discovery_result baseline
                       WHERE baseline.execution_id = p_execution_id AND baseline.created_at < v_rework_at)
    ) THEN
        RETURN;
    END IF;

    PERFORM record_product_process_stage_visit(
        p_execution_id, 'specification', 'succeeded',
        format('Discovery version approved by %s', p_approved_by),
        'conversation_approval', p_approval_id::text
    );
END;
$$;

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
    v_last_reason TEXT;
    v_visit_number INTEGER;
    v_event_number INTEGER;
    v_event_type TEXT;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended(p_execution_id::text || ':' || p_stage_id, 0));
    SELECT state, reason, visit_number, event_number
      INTO v_last_state, v_last_reason, v_visit_number, v_event_number
      FROM product_process_stage_visit
     WHERE execution_id = p_execution_id AND stage_id = p_stage_id
     ORDER BY visit_number DESC, event_number DESC
     LIMIT 1;

    IF NOT FOUND THEN
        v_visit_number := 1;
        v_event_number := 1;
        v_event_type := 'entered';
    ELSIF v_last_state = p_state AND v_last_reason = p_reason THEN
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
    v_missing BIGINT;
    v_latest_status TEXT;
    v_reason TEXT;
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
        -- Ordinary source writes cannot erase a human-requested specification rework.
        SELECT latest.state, latest.reason INTO v_latest_status, v_reason
          FROM product_process_stage_visit latest
         WHERE latest.execution_id = p_execution_id AND latest.stage_id = p_stage_id
           AND latest.visit_number = (SELECT max(visit_number) FROM product_process_stage_visit WHERE execution_id = p_execution_id AND stage_id = p_stage_id)
           AND latest.event_number = (SELECT max(event_number) FROM product_process_stage_visit WHERE execution_id = p_execution_id AND stage_id = p_stage_id AND visit_number = latest.visit_number)
           AND EXISTS (SELECT 1 FROM product_process_stage_visit rework WHERE rework.execution_id = p_execution_id AND rework.stage_id = p_stage_id AND rework.visit_number = latest.visit_number AND rework.source_kind = 'mr_review' AND rework.reason LIKE '%human_decision: specification_rework%');
        IF FOUND THEN
            RETURN QUERY SELECT v_latest_status, v_reason;
            RETURN;
        END IF;
        IF EXISTS (SELECT 1 FROM spec_execution_plan p WHERE p.spec_change_id = v_spec_change) THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, 'an approved specification execution plan exists'::TEXT;
        ELSE
            RETURN QUERY SELECT 'not_started'::TEXT, 'no approved specification execution plan exists'::TEXT;
        END IF;
        RETURN;
    ELSIF p_adapter = 'task_plan' THEN
        SELECT count(*) INTO v_count FROM agent_task t WHERE t.repository_change_id = v_change AND t.product_process_execution_id = p_execution_id;
        IF v_count > 0 THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, format('%s execution tasks are available', v_count);
        ELSE
            RETURN QUERY SELECT 'not_started'::TEXT, 'the execution has no task plan yet';
        END IF;
        RETURN;
    ELSIF p_adapter = 'managed_coding_chain' THEN
        SELECT count(DISTINCT t.id), count(r.id),
               count(*) FILTER (WHERE r.status IN ('created', 'running')),
               count(*) FILTER (WHERE r.status IN ('waiting_feedback', 'waiting_human'))
          INTO v_count, v_runs, v_active, v_waiting
          FROM agent_task t LEFT JOIN agent_run r ON r.agent_task_id = t.id
         WHERE t.repository_change_id = v_change AND t.product_process_execution_id = p_execution_id;
        SELECT count(*) INTO v_artifacts FROM (
            SELECT t.merge_request_id AS id FROM agent_task t WHERE t.repository_change_id = v_change AND t.product_process_execution_id = p_execution_id AND t.merge_request_id IS NOT NULL
            UNION
            SELECT p.merge_request_id AS id FROM agent_provenance p WHERE p.repository_change_id = v_change AND p.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = p_execution_id) AND p.merge_request_id IS NOT NULL
        ) linked;
        IF v_active > 0 THEN
            RETURN QUERY SELECT 'running'::TEXT, format('%s coding attempt(s) are active', v_active);
        ELSIF v_waiting > 0 THEN
            RETURN QUERY SELECT 'waiting'::TEXT, format('%s coding attempt(s) await a person or system', v_waiting);
        ELSIF v_artifacts > 0 THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, format('%s linked merge request(s) provide coding output', v_artifacts);
        ELSIF v_count = 0 THEN
            RETURN QUERY SELECT 'not_started'::TEXT, 'the execution has no coding tasks yet';
        ELSIF v_runs > 0 THEN
            RETURN QUERY SELECT 'unknown'::TEXT, 'terminal attempts have no linked merge-request evidence';
        ELSE
            RETURN QUERY SELECT 'waiting'::TEXT, format('%s coding task(s) have no linked attempt yet', v_count);
        END IF;
        RETURN;
    ELSIF p_adapter = 'checks' THEN
        SELECT count(DISTINCT p.commit_sha), count(c.id),
               count(*) FILTER (WHERE c.status IN ('queued', 'in_progress')),
               count(*) FILTER (WHERE c.status = 'completed' AND c.conclusion IS DISTINCT FROM 'success'),
               count(*) FILTER (WHERE c.id IS NULL)
          INTO v_artifacts, v_count, v_pending, v_failed, v_missing
          FROM agent_provenance p
          LEFT JOIN mr_status_check c ON c.repo_id = p.repo_id AND c.sha = p.commit_sha
         WHERE p.repository_change_id = v_change AND p.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = p_execution_id) AND p.commit_sha IS NOT NULL;
        IF v_count = 0 AND v_artifacts > 0 THEN
            RETURN QUERY SELECT 'waiting'::TEXT, 'linked code has no check result yet'::TEXT;
        ELSIF v_count = 0 THEN
            RETURN QUERY SELECT 'not_started'::TEXT, 'no linked code SHA has a check result'::TEXT;
        ELSIF v_pending > 0 THEN
            RETURN QUERY SELECT 'running'::TEXT, format('%s check(s) are queued or running', v_pending);
        ELSIF v_failed > 0 THEN
            RETURN QUERY SELECT 'failed'::TEXT, format('%s check(s) did not conclude successfully', v_failed);
        ELSIF v_missing > 0 THEN
            RETURN QUERY SELECT 'waiting'::TEXT, 'some linked code SHAs have no check result yet'::TEXT;
        ELSIF NOT EXISTS (
            SELECT 1 FROM agent_provenance p JOIN mr_status_check c ON c.repo_id = p.repo_id AND c.sha = p.commit_sha
             WHERE p.repository_change_id = v_change AND p.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = p_execution_id) AND p.commit_sha IS NOT NULL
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
    ELSIF p_adapter = 'review' THEN
        -- The human review hook owns rework visits; unrelated writes preserve its decision.
        SELECT visit.state, visit.reason INTO v_latest_status, v_reason
          FROM product_process_stage_visit visit
         WHERE visit.execution_id = p_execution_id AND visit.stage_id = p_stage_id
           AND visit.source_kind = 'mr_review'
           AND visit.source_ref IN (SELECT id::text FROM product_process_linked_merge_requests(p_execution_id))
         ORDER BY visit.visit_number DESC, visit.event_number DESC LIMIT 1;
        IF FOUND THEN
            RETURN QUERY SELECT v_latest_status, v_reason;
        ELSE
            RETURN QUERY SELECT 'unknown'::TEXT, 'no human review exists for this execution'::TEXT;
        END IF;
        RETURN;
    ELSIF p_adapter = 'human_acceptance_archive' THEN
        IF EXISTS (
            SELECT 1 FROM repository_change_acceptance accepted
             WHERE accepted.repo_id = v_repo AND accepted.repository_change_id = v_change
               AND accepted.commit_sha IN (SELECT p.commit_sha FROM agent_provenance p JOIN agent_task t ON t.id = p.agent_task_id WHERE t.product_process_execution_id = p_execution_id AND p.repo_id = v_repo)
            UNION ALL
            SELECT 1 FROM conversation_event accepted JOIN conversation_session session ON session.id = accepted.session_id
             WHERE session.repo_id = v_repo AND accepted.kind = 'request' AND accepted.payload->>'action' = 'acceptance'
               AND coalesce(accepted.payload->>'repository_change_id', accepted.payload #>> '{payload,repository_change_id}') = v_change::text
               AND coalesce(accepted.payload->>'commit_sha', accepted.payload #>> '{payload,commit_sha}') IN
                   (SELECT p.commit_sha FROM agent_provenance p JOIN agent_task t ON t.id = p.agent_task_id WHERE t.product_process_execution_id = p_execution_id AND p.repo_id = v_repo)
        ) THEN
            RETURN QUERY SELECT 'succeeded'::TEXT, 'the linked implementation has a human acceptance record'::TEXT;
        ELSE
            RETURN QUERY SELECT 'unknown'::TEXT, 'no human acceptance exists for this execution'::TEXT;
        END IF;
        RETURN;
    ELSE
        RETURN QUERY SELECT 'unknown'::TEXT, format('adapter %s has no state projection', p_adapter);
    END IF;
END;
$$;
CREATE FUNCTION product_process_stage_visit_on_mr_review() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_execution RECORD;
    v_state TEXT;
    v_reason TEXT;
    v_last_state TEXT;
    v_visit_number INTEGER;
    v_event_number INTEGER;
    v_review_state TEXT;
    v_review_visit_number INTEGER;
    v_review_event_number INTEGER;
    v_review_event_type TEXT;
BEGIN
    v_state := CASE NEW.state WHEN 'approved' THEN 'succeeded' ELSE 'waiting' END;
    v_reason := CASE NEW.state
        WHEN 'approved' THEN format('MR review %s approved by %s', NEW.id, NEW.reviewer_subject)
        ELSE format('MR review %s requested specification rework by %s (human_decision: specification_rework)', NEW.id, NEW.reviewer_subject)
    END;

    FOR v_execution IN
        SELECT DISTINCT execution.id, execution.definition
          FROM product_process_execution execution
         WHERE execution.repo_id = (
                   SELECT coalesce(mr.target_repo_id, mr.source_repo_id)
                     FROM merge_request mr WHERE mr.id = NEW.mr_id
               )
           AND (
               EXISTS (SELECT 1 FROM agent_task task WHERE task.product_process_execution_id = execution.id AND task.repository_change_id = execution.repository_change_id AND task.merge_request_id = NEW.mr_id)
               OR EXISTS (SELECT 1 FROM agent_provenance provenance WHERE provenance.repository_change_id = execution.repository_change_id AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id) AND provenance.merge_request_id = NEW.mr_id)
           )
           AND EXISTS (
               SELECT 1 FROM jsonb_array_elements(execution.definition->'transitions') transition
                WHERE transition->>'id' = 'review_back_to_specification'
                  AND transition->>'from' = 'review'
                  AND transition->>'to' = 'specification'
                  AND transition->>'kind' = 'rework'
                  AND transition->>'condition' = 'rework_requested'
                  AND transition->>'human_decision' = 'specification_rework'
           )
    LOOP
        IF EXISTS (SELECT 1 FROM jsonb_array_elements(v_execution.definition->'stages') stage
                    WHERE stage->>'id' = 'review' AND stage->>'adapter' = 'review') THEN
            PERFORM pg_advisory_xact_lock(hashtextextended(v_execution.id::text || ':review', 0));
            SELECT state, visit_number, event_number INTO v_review_state, v_review_visit_number, v_review_event_number
              FROM product_process_stage_visit
             WHERE execution_id = v_execution.id AND stage_id = 'review'
             ORDER BY visit_number DESC, event_number DESC LIMIT 1;
            IF NOT FOUND THEN
                v_review_visit_number := 1;
                v_review_event_number := 1;
                v_review_event_type := 'entered';
            ELSIF v_review_state IN ('succeeded', 'failed', 'skipped', 'cancelled') AND v_review_state IS DISTINCT FROM v_state THEN
                v_review_visit_number := v_review_visit_number + 1;
                v_review_event_number := 1;
                v_review_event_type := 'entered';
            ELSE
                v_review_event_number := v_review_event_number + 1;
                v_review_event_type := 'state_changed';
            END IF;
            INSERT INTO product_process_stage_visit (
                execution_id, stage_id, visit_number, event_number, event_type,
                from_state, state, reason, source_kind, source_ref
            ) VALUES (
                v_execution.id, 'review', v_review_visit_number, v_review_event_number, v_review_event_type,
                v_review_state, v_state, v_reason, 'mr_review', NEW.mr_id::text
            );
        END IF;

        IF NEW.state = 'changes_requested'
           AND EXISTS (SELECT 1 FROM jsonb_array_elements(v_execution.definition->'stages') stage
                        WHERE stage->>'id' = 'specification' AND stage->>'adapter' = 'approved_specification') THEN
            PERFORM pg_advisory_xact_lock(hashtextextended(v_execution.id::text || ':specification', 0));
            SELECT state, visit_number INTO v_last_state, v_visit_number
              FROM product_process_stage_visit
             WHERE execution_id = v_execution.id AND stage_id = 'specification'
             ORDER BY visit_number DESC, event_number DESC LIMIT 1;
            IF NOT FOUND THEN
                v_visit_number := 1;
            ELSE
                v_visit_number := v_visit_number + 1;
            END IF;
            INSERT INTO product_process_stage_visit (
                execution_id, stage_id, visit_number, event_number, event_type,
                from_state, state, reason, source_kind, source_ref
            ) VALUES (
                v_execution.id, 'specification', v_visit_number, 1, 'entered',
                v_last_state, 'running', v_reason, 'mr_review', NEW.mr_id::text
            );
        END IF;
    END LOOP;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_stage_visit_mr_review
AFTER INSERT OR UPDATE OF state ON mr_review
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_mr_review();
DROP TRIGGER product_process_stage_visit_task_write ON agent_task;
CREATE TRIGGER product_process_stage_visit_task_write
AFTER INSERT OR UPDATE OF status, merge_request_id, product_process_execution_id, repository_change_id OR DELETE ON agent_task
FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_task_write();

DO $$
DECLARE v_change UUID;
BEGIN
    FOR v_change IN SELECT DISTINCT repository_change_id FROM product_process_execution LOOP
        PERFORM refresh_product_process_delivery(v_change, 'migration', '0182-product-process-execution-observation');
    END LOOP;
END;
$$;

--rollback DROP TRIGGER product_process_stage_visit_acceptance_record ON repository_change_acceptance;
--rollback DROP TRIGGER product_process_stage_visit_acceptance_event ON conversation_event;
--rollback DROP TRIGGER product_process_stage_visit_plan ON spec_execution_plan;
--rollback DROP FUNCTION product_process_stage_visit_on_acceptance();
--rollback DROP FUNCTION product_process_stage_visit_on_plan();
--rollback DROP TRIGGER product_process_stage_visit_mr_review ON mr_review;
--rollback DROP FUNCTION product_process_stage_visit_on_mr_review();
--rollback ALTER FUNCTION product_process_stage_visit_on_mr_review_before_0182() RENAME TO product_process_stage_visit_on_mr_review;
--rollback CREATE TRIGGER product_process_stage_visit_mr_review AFTER INSERT OR UPDATE OF state ON mr_review FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_mr_review();
--rollback DROP TRIGGER product_process_stage_visit_task_write ON agent_task;
--rollback CREATE TRIGGER product_process_stage_visit_task_write AFTER INSERT OR UPDATE OF status, merge_request_id OR DELETE ON agent_task FOR EACH ROW EXECUTE FUNCTION product_process_stage_visit_on_task_write();
--rollback DROP FUNCTION product_process_delivery_observation(UUID, TEXT, TEXT);
--rollback ALTER FUNCTION product_process_delivery_observation_before_0182(UUID, TEXT, TEXT) RENAME TO product_process_delivery_observation;
--rollback DROP FUNCTION record_product_process_stage_visit(UUID, TEXT, TEXT, TEXT, TEXT, TEXT);
--rollback ALTER FUNCTION record_product_process_stage_visit_before_0182(UUID, TEXT, TEXT, TEXT, TEXT, TEXT) RENAME TO record_product_process_stage_visit;
--rollback DROP FUNCTION resolve_product_process_specification_rework(UUID, TEXT, TEXT, UUID, UUID, TEXT, TIMESTAMPTZ);
--rollback ALTER FUNCTION resolve_product_process_specification_rework_before_0182(UUID, TEXT, TEXT, UUID, UUID, TEXT, TIMESTAMPTZ) RENAME TO resolve_product_process_specification_rework;
--rollback DROP FUNCTION product_process_linked_merge_requests(UUID);
