--liquibase formatted sql

-- Keep human review triggers attached to executions through their linked task,
-- whose operations change can differ from the execution's repository change.
--changeset ai-author:0214-product-process-human-hook-operations-trace splitStatements:false
DO $$
DECLARE
    v_definition TEXT;
    v_old_task_predicate CONSTANT TEXT := 'task.repository_change_id = execution.repository_change_id AND task.merge_request_id = NEW.mr_id';
    v_new_task_predicate CONSTANT TEXT := 'task.merge_request_id = NEW.mr_id';
    v_old_provenance_predicate CONSTANT TEXT := 'provenance.repository_change_id = execution.repository_change_id AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id)';
    v_new_provenance_predicate CONSTANT TEXT := 'provenance.repository_change_id = (SELECT task.repository_change_id FROM agent_task task WHERE task.id = provenance.agent_task_id AND task.product_process_execution_id = execution.id) AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id)';
BEGIN
    SELECT pg_get_functiondef('product_process_stage_visit_on_mr_review()'::regprocedure) INTO v_definition;
    IF position(v_old_task_predicate IN v_definition) = 0 OR position(v_old_provenance_predicate IN v_definition) = 0 THEN
        RAISE EXCEPTION 'unexpected stage visit review trigger definition';
    END IF;
    v_definition := replace(v_definition, v_old_task_predicate, v_new_task_predicate);
    v_definition := replace(v_definition, v_old_provenance_predicate, v_new_provenance_predicate);
    EXECUTE v_definition;

    SELECT pg_get_functiondef('product_process_human_gate_outbox()'::regprocedure) INTO v_definition;
    IF position(v_old_task_predicate IN v_definition) = 0 OR position(v_old_provenance_predicate IN v_definition) = 0 THEN
        RAISE EXCEPTION 'unexpected human gate outbox trigger definition';
    END IF;
    v_definition := replace(v_definition, v_old_task_predicate, v_new_task_predicate);
    v_definition := replace(v_definition, v_old_provenance_predicate, v_new_provenance_predicate);
    EXECUTE v_definition;
END;
$$;

--rollback DO $$ DECLARE v_definition TEXT; BEGIN SELECT pg_get_functiondef('product_process_stage_visit_on_mr_review()'::regprocedure) INTO v_definition; v_definition := replace(v_definition, 'task.merge_request_id = NEW.mr_id', 'task.repository_change_id = execution.repository_change_id AND task.merge_request_id = NEW.mr_id'); v_definition := replace(v_definition, 'provenance.repository_change_id = (SELECT task.repository_change_id FROM agent_task task WHERE task.id = provenance.agent_task_id AND task.product_process_execution_id = execution.id) AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id)', 'provenance.repository_change_id = execution.repository_change_id AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id)'); EXECUTE v_definition; SELECT pg_get_functiondef('product_process_human_gate_outbox()'::regprocedure) INTO v_definition; v_definition := replace(v_definition, 'task.merge_request_id = NEW.mr_id', 'task.repository_change_id = execution.repository_change_id AND task.merge_request_id = NEW.mr_id'); v_definition := replace(v_definition, 'provenance.repository_change_id = (SELECT task.repository_change_id FROM agent_task task WHERE task.id = provenance.agent_task_id AND task.product_process_execution_id = execution.id) AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id)', 'provenance.repository_change_id = execution.repository_change_id AND provenance.agent_task_id IN (SELECT id FROM agent_task WHERE product_process_execution_id = execution.id)'); EXECUTE v_definition; END $$;
