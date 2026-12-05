--liquibase formatted sql

-- system-development-context D-02: an owner decision names the line further
-- work continues on. The primary line (`main`) is the line execution already
-- uses -- changes are executed against each repository's default branch -- so
-- confirming it must lift the uncertain-target fence. Confirmation to any
-- other line still waits for line-aware execution.

--changeset ai-author:0254-system-development-context-primary-target splitStatements:false
CREATE OR REPLACE FUNCTION block_unconfirmed_change_task_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_state TEXT;
    v_line_id UUID;
    v_active_target UUID;
    v_system_id UUID;
    v_primary_line UUID;
BEGIN
    IF NEW.spec_change_task_id IS NULL OR (TG_OP = 'UPDATE' AND NEW.status <> 'in_progress' AND NEW.spec_change_task_id IS NOT DISTINCT FROM OLD.spec_change_task_id) THEN
        RETURN NEW;
    END IF;
    SELECT c.historical_target_state, c.line_id, c.active_target_line_id, c.system_id
      INTO v_state, v_line_id, v_active_target, v_system_id
      FROM spec_change_task task JOIN spec_change c ON c.id = task.spec_change_id
     WHERE task.id = NEW.spec_change_task_id;
    IF FOUND THEN
        SELECT id INTO v_primary_line FROM system_line WHERE system_id = v_system_id AND line_key = 'main';
        IF (v_state = 'UNCERTAIN' AND v_active_target IS DISTINCT FROM v_line_id AND v_active_target IS DISTINCT FROM v_primary_line)
           OR (v_active_target IS NOT NULL AND v_active_target <> v_line_id AND v_active_target IS DISTINCT FROM v_primary_line) THEN
            RAISE EXCEPTION 'change target is uncertain; task writes are disabled until the System owner confirms a compatible target line';
        END IF;
    END IF;
    RETURN NEW;
END $$;

CREATE OR REPLACE FUNCTION block_unconfirmed_change_run_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_change_id UUID;
    v_state TEXT;
    v_line_id UUID;
    v_active_target UUID;
    v_system_id UUID;
    v_primary_line UUID;
BEGIN
    IF NEW.status NOT IN ('created', 'running') THEN
        RETURN NEW;
    END IF;
    v_change_id := NEW.spec_change_id;
    IF v_change_id IS NULL AND NEW.agent_task_id IS NOT NULL THEN
        SELECT task.spec_change_id INTO v_change_id
          FROM agent_task at JOIN spec_change_task task ON task.id = at.spec_change_task_id
         WHERE at.id = NEW.agent_task_id;
    END IF;
    IF v_change_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT historical_target_state, line_id, active_target_line_id, system_id
      INTO v_state, v_line_id, v_active_target, v_system_id
      FROM spec_change WHERE id = v_change_id;
    SELECT id INTO v_primary_line FROM system_line WHERE system_id = v_system_id AND line_key = 'main';
    IF (v_state = 'UNCERTAIN' AND v_active_target IS DISTINCT FROM v_line_id AND v_active_target IS DISTINCT FROM v_primary_line) OR (v_active_target IS NOT NULL AND v_active_target <> v_line_id AND v_active_target IS DISTINCT FROM v_primary_line) THEN
        RAISE EXCEPTION 'change target is uncertain; agent runs are disabled until the System owner confirms a compatible target line';
    END IF;
    RETURN NEW;
END $$;

--rollback CREATE OR REPLACE FUNCTION block_unconfirmed_change_task_write() RETURNS trigger LANGUAGE plpgsql AS $$ DECLARE v_state TEXT; v_line_id UUID; v_active_target UUID; BEGIN IF NEW.spec_change_task_id IS NULL OR (TG_OP = 'UPDATE' AND NEW.status <> 'in_progress' AND NEW.spec_change_task_id IS NOT DISTINCT FROM OLD.spec_change_task_id) THEN RETURN NEW; END IF; SELECT c.historical_target_state, c.line_id, c.active_target_line_id INTO v_state, v_line_id, v_active_target FROM spec_change_task task JOIN spec_change c ON c.id = task.spec_change_id WHERE task.id = NEW.spec_change_task_id; IF FOUND AND ((v_state = 'UNCERTAIN' AND v_active_target IS DISTINCT FROM v_line_id) OR (v_active_target IS NOT NULL AND v_active_target <> v_line_id)) THEN RAISE EXCEPTION 'change target is uncertain; task writes are disabled until the System owner confirms a compatible target line'; END IF; RETURN NEW; END $$;
--rollback CREATE OR REPLACE FUNCTION block_unconfirmed_change_run_write() RETURNS trigger LANGUAGE plpgsql AS $$ DECLARE v_change_id UUID; v_state TEXT; v_line_id UUID; v_active_target UUID; BEGIN IF NEW.status NOT IN ('created', 'running') THEN RETURN NEW; END IF; v_change_id := NEW.spec_change_id; IF v_change_id IS NULL AND NEW.agent_task_id IS NOT NULL THEN SELECT task.spec_change_id INTO v_change_id FROM agent_task at JOIN spec_change_task task ON task.id = at.spec_change_task_id WHERE at.id = NEW.agent_task_id; END IF; IF v_change_id IS NULL THEN RETURN NEW; END IF; SELECT historical_target_state, line_id, active_target_line_id INTO v_state, v_line_id, v_active_target FROM spec_change WHERE id = v_change_id; IF FOUND AND ((v_state = 'UNCERTAIN' AND v_active_target IS DISTINCT FROM v_line_id) OR (v_active_target IS NOT NULL AND v_active_target <> v_line_id)) THEN RAISE EXCEPTION 'change target is uncertain; agent runs are disabled until the System owner confirms a compatible target line'; END IF; RETURN NEW; END $$;
