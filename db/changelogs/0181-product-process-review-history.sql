--liquibase formatted sql

-- Product-process human reviews append durable evidence and follow only
-- transitions declared by each execution's pinned process definition.
--changeset ai-author:0181-product-process-review-history splitStatements:false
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
               EXISTS (SELECT 1 FROM agent_task task WHERE task.repository_change_id = execution.repository_change_id AND task.merge_request_id = NEW.mr_id)
               OR EXISTS (SELECT 1 FROM agent_provenance provenance WHERE provenance.repository_change_id = execution.repository_change_id AND provenance.merge_request_id = NEW.mr_id)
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

    PERFORM record_product_process_stage_visit(
        p_execution_id, 'specification', 'succeeded',
        format('Discovery version approved by %s', p_approved_by),
        'conversation_approval', p_approval_id::text
    );
END;
$$;

CREATE FUNCTION product_process_specification_approval_on_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_execution_id UUID;
BEGIN
    FOR v_execution_id IN
        SELECT result.execution_id FROM product_process_discovery_result result
         WHERE result.intent_sha = NEW.intent_sha AND result.spec_sha = NEW.spec_sha
           AND result.sources @> jsonb_build_array(jsonb_build_object('kind', 'conversation_event', 'session_id', NEW.session_id::text))
    LOOP
        PERFORM resolve_product_process_specification_rework(
            v_execution_id, NEW.intent_sha, NEW.spec_sha, NEW.session_id, NEW.id, NEW.approved_by, NEW.created_at
        );
    END LOOP;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_specification_approval_visit
AFTER INSERT ON conversation_version_approval
FOR EACH ROW EXECUTE FUNCTION product_process_specification_approval_on_write();

CREATE FUNCTION product_process_discovery_approval_on_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_approval RECORD;
    v_session_id UUID;
BEGIN
    SELECT (source->>'session_id')::uuid INTO v_session_id
      FROM jsonb_array_elements(NEW.sources) source
     WHERE source->>'kind' = 'conversation_event'
     LIMIT 1;
    IF v_session_id IS NULL THEN
        RETURN NEW;
    END IF;
    FOR v_approval IN
        SELECT approval.id, approval.approved_by, approval.created_at, approval.session_id
          FROM conversation_version_approval approval
         WHERE approval.session_id = v_session_id
           AND approval.intent_sha = NEW.intent_sha AND approval.spec_sha = NEW.spec_sha
    LOOP
        PERFORM resolve_product_process_specification_rework(
            NEW.execution_id, NEW.intent_sha, NEW.spec_sha, v_approval.session_id,
            v_approval.id, v_approval.approved_by, v_approval.created_at
        );
    END LOOP;
    RETURN NEW;
END;
$$;

CREATE TRIGGER product_process_discovery_approval_visit
AFTER INSERT ON product_process_discovery_result
FOR EACH ROW EXECUTE FUNCTION product_process_discovery_approval_on_write();

--rollback DROP TRIGGER product_process_stage_visit_mr_review ON mr_review;
--rollback DROP FUNCTION product_process_stage_visit_on_mr_review();
--rollback DROP TRIGGER product_process_discovery_approval_visit ON product_process_discovery_result;
--rollback DROP FUNCTION product_process_discovery_approval_on_write();
--rollback DROP TRIGGER product_process_specification_approval_visit ON conversation_version_approval;
--rollback DROP FUNCTION product_process_specification_approval_on_write();
--rollback DROP FUNCTION resolve_product_process_specification_rework(UUID, TEXT, TEXT, UUID, UUID, TEXT, TIMESTAMPTZ);
