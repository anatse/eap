-- Persist a human decision and its product-process hook dispatch in one transaction.
--changeset ai-author:0205-product-process-human-hook-outbox splitStatements:false
CREATE FUNCTION product_process_human_gate_outbox() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_execution RECORD;
    v_repo UUID;
    v_visit_number INTEGER;
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.state IS NOT DISTINCT FROM OLD.state THEN
        RETURN NEW;
    END IF;
    IF NEW.state <> 'approved' OR NEW.author_kind <> 'human' THEN
        RETURN NEW;
    END IF;

    SELECT COALESCE(mr.target_repo_id, mr.source_repo_id) INTO v_repo
      FROM merge_request mr WHERE mr.id = NEW.mr_id;
    FOR v_execution IN
        SELECT DISTINCT execution.id
          FROM product_process_execution execution
         WHERE execution.repo_id = v_repo
           AND (
               EXISTS (SELECT 1 FROM agent_task task WHERE task.product_process_execution_id = execution.id AND task.repository_change_id = execution.repository_change_id AND task.merge_request_id = NEW.mr_id)
               OR EXISTS (SELECT 1 FROM agent_provenance provenance WHERE provenance.repository_change_id = execution.repository_change_id AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id) AND provenance.merge_request_id = NEW.mr_id)
           )
           AND EXISTS (
               SELECT 1 FROM jsonb_array_elements(execution.definition->'stages') stage
                WHERE stage->>'id' = 'review'
                  AND stage->>'adapter' = 'review'
                  AND jsonb_array_length(COALESCE(stage->'after_skills', '[]'::jsonb)) > 0
                  AND stage ? 'agent'
           )
    LOOP
        SELECT visit_number INTO v_visit_number FROM product_process_stage_visit
         WHERE execution_id = v_execution.id AND stage_id = 'review'
           AND source_kind = 'mr_review' AND source_ref = NEW.mr_id::text
         ORDER BY visit_number DESC, event_number DESC LIMIT 1;
        IF v_visit_number IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM product_process_phase_invocation phase
             WHERE phase.execution_id = v_execution.id AND phase.stage_id = 'review'
               AND phase.visit_number = v_visit_number AND phase.phase = 'main'
               AND phase.input->>'review_id' = NEW.id::text
        ) THEN
            UPDATE product_process_stage_visit
               SET state = 'waiting',
                   reason = reason || '; waiting for pinned after hooks'
             WHERE execution_id = v_execution.id AND stage_id = 'review'
               AND visit_number = v_visit_number AND source_kind = 'mr_review'
               AND source_ref = NEW.mr_id::text;
            INSERT INTO outbox (repo_id, topic, event_key, payload)
            VALUES (v_repo, 'product-process-human-gate', NEW.id::text,
                    jsonb_build_object('repo_id', v_repo, 'execution_id', v_execution.id,
                                       'mr_id', NEW.mr_id, 'review_id', NEW.id, 'state', NEW.state));
            PERFORM pg_notify('platform_outbox', v_repo::text);
        END IF;
    END LOOP;
    RETURN NEW;
END;
$$;

CREATE TRIGGER zz_product_process_human_gate_outbox
AFTER INSERT OR UPDATE OF state ON mr_review
FOR EACH ROW EXECUTE FUNCTION product_process_human_gate_outbox();

--rollback DROP TRIGGER zz_product_process_human_gate_outbox ON mr_review;
--rollback DROP FUNCTION product_process_human_gate_outbox();
