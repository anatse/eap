--liquibase formatted sql

--changeset ai-author:0194-agent-task-event-table
-- agent-images-and-run-journal 2.6 (REQ-ATH-001): the history of a task -- what the platform and its agents did with it, in order. It is
-- the top layer: written always, whatever the organization's detailed-journal setting, and not touched by that journal's term or by
-- "Delete journals"; it lives as long as the task. It holds decisions and identifiers, never the text of a model request or answer.
CREATE TABLE agent_task_event (
    task_id     UUID        NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    seq         INTEGER     NOT NULL CHECK (seq >= 1),
    kind        TEXT        NOT NULL CHECK (kind IN ('created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled',
                                                      'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked')),
    run_id      UUID,
    actor       TEXT,
    data        JSONB       NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(data) = 'object' AND octet_length(data::text) <= 8192),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (task_id, seq)
);

--rollback DROP TABLE agent_task_event;

--changeset ai-author:0194-agent-task-event-fn splitStatements:false
-- The one way an event is added: the task row is locked first, so two writers of the same task get consecutive numbers and the order is the
-- order the platform did things in. Triggers (below) call it from the places the platform changes a task, a run, a dispatch evaluation or a
-- retry, so no path -- REST, MCP, the controller, a sweep -- has to remember to.
CREATE FUNCTION agent_task_event_add(p_task UUID, p_kind TEXT, p_run UUID, p_actor TEXT, p_data JSONB) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1 FROM agent_task WHERE id = p_task FOR UPDATE;
    INSERT INTO agent_task_event (task_id, seq, kind, run_id, actor, data)
    VALUES (p_task, COALESCE((SELECT max(seq) FROM agent_task_event WHERE task_id = p_task), 0) + 1, p_kind, p_run, p_actor, COALESCE(p_data, '{}'::jsonb));
END
$$;

--rollback DROP FUNCTION agent_task_event_add(UUID, TEXT, UUID, TEXT, JSONB);

--changeset ai-author:0194-agent-task-event-task-trigger splitStatements:false
CREATE FUNCTION agent_task_event_on_task() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        PERFORM agent_task_event_add(NEW.id, 'created', NULL, NEW.author_subject, jsonb_build_object('status', NEW.status));
        RETURN NEW;
    END IF;
    IF OLD.status IS DISTINCT FROM NEW.status THEN
        IF NEW.status = 'in_progress' THEN
            PERFORM agent_task_event_add(NEW.id, 'claimed', NULL, NEW.claimed_by, jsonb_build_object('from', OLD.status));
        ELSIF NEW.status = 'done' THEN
            PERFORM agent_task_event_add(NEW.id, 'completed', NULL, NULL, '{}'::jsonb);
        ELSIF NEW.status = 'cancelled' THEN
            PERFORM agent_task_event_add(NEW.id, 'cancelled', NULL, NULL, jsonb_build_object('from', OLD.status));
        ELSIF NEW.status = 'blocked' THEN
            PERFORM agent_task_event_add(NEW.id, 'blocked', NULL, NULL, jsonb_build_object('reason', NEW.blocked_reason, 'from', OLD.status));
        ELSIF NEW.status = 'open' AND OLD.status = 'in_progress' THEN
            PERFORM agent_task_event_add(NEW.id, 'released', NULL, OLD.claimed_by, '{}'::jsonb);
        ELSIF NEW.status = 'open' THEN
            PERFORM agent_task_event_add(NEW.id, 'reopened', NULL, NULL, jsonb_build_object('from', OLD.status, 'reason', OLD.blocked_reason));
        END IF;
    END IF;
    IF OLD.merge_request_id IS DISTINCT FROM NEW.merge_request_id AND NEW.merge_request_id IS NOT NULL THEN
        PERFORM agent_task_event_add(NEW.id, 'mr_linked', NULL, NULL, jsonb_build_object('merge_request_id', NEW.merge_request_id));
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER agent_task_event_task_trigger
    AFTER INSERT OR UPDATE OF status, merge_request_id ON agent_task
    FOR EACH ROW EXECUTE FUNCTION agent_task_event_on_task();

--rollback DROP TRIGGER agent_task_event_task_trigger ON agent_task;
--rollback DROP FUNCTION agent_task_event_on_task();

--changeset ai-author:0194-agent-task-event-run-trigger splitStatements:false
CREATE FUNCTION agent_task_event_on_run() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    terminal CONSTANT TEXT[] := ARRAY['completed', 'failed', 'cancelled', 'timed_out'];
    failure_class TEXT;
BEGIN
    IF NEW.agent_task_id IS NULL THEN
        RETURN NEW;
    END IF;
    IF NEW.status = 'running' AND (TG_OP = 'INSERT' OR OLD.status IS DISTINCT FROM 'running') AND NOT (TG_OP = 'UPDATE' AND OLD.status = ANY(terminal)) THEN
        PERFORM agent_task_event_add(NEW.agent_task_id, 'run_started', NEW.id, NULL,
            jsonb_build_object('harness', NEW.harness, 'model_id', NEW.model_id, 'profile_id', NEW.profile_id, 'profile_version', NEW.profile_version));
    ELSIF NEW.status = ANY(terminal) AND (TG_OP = 'INSERT' OR NOT (OLD.status = ANY(terminal))) THEN
        SELECT class INTO failure_class FROM agent_run_failure WHERE run_id = NEW.id;
        PERFORM agent_task_event_add(NEW.agent_task_id, 'run_finished', NEW.id, NULL,
            jsonb_build_object('status', NEW.status, 'outcome', NEW.outcome, 'failure_class', failure_class, 'summary', left(NEW.summary, 300)));
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER agent_task_event_run_trigger
    AFTER INSERT OR UPDATE OF status ON agent_run
    FOR EACH ROW EXECUTE FUNCTION agent_task_event_on_run();

--rollback DROP TRIGGER agent_task_event_run_trigger ON agent_run;
--rollback DROP FUNCTION agent_task_event_on_run();

--changeset ai-author:0194-agent-task-event-dispatch-trigger splitStatements:false
-- The controller's evaluation of an open task (0143) is rewritten at every poll. The event is written when what it says changes -- the
-- reason or the candidates of a wait, the profile of a selection -- and not at every poll: a hundred polls of the same wait are one event.
CREATE FUNCTION agent_task_event_on_dispatch_evaluation() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    last_kind TEXT;
    last_data JSONB;
    next_kind TEXT;
    next_data JSONB;
BEGIN
    IF NEW.state = 'selected' THEN
        next_kind := 'dispatched';
        next_data := COALESCE(NEW.explanation -> 'selected', '{}'::jsonb) || jsonb_build_object('role', NEW.explanation -> 'role');
    ELSE
        next_kind := 'waiting';
        next_data := jsonb_build_object(
            'reason', COALESCE(NEW.explanation ->> 'reason', 'no_eligible_profile'),
            'role', NEW.explanation -> 'role',
            'excluded_candidates', COALESCE(NEW.explanation -> 'excluded_candidates', '[]'::jsonb));
    END IF;
    SELECT kind, data INTO last_kind, last_data FROM agent_task_event WHERE task_id = NEW.task_id ORDER BY seq DESC LIMIT 1;
    IF last_kind IS NOT DISTINCT FROM next_kind AND last_data IS NOT DISTINCT FROM next_data THEN
        RETURN NEW;
    END IF;
    PERFORM agent_task_event_add(NEW.task_id, next_kind, NULL, NULL, next_data);
    RETURN NEW;
END
$$;

CREATE TRIGGER agent_task_event_dispatch_trigger
    AFTER INSERT OR UPDATE OF state, explanation ON managed_dispatch_evaluation
    FOR EACH ROW EXECUTE FUNCTION agent_task_event_on_dispatch_evaluation();

--rollback DROP TRIGGER agent_task_event_dispatch_trigger ON managed_dispatch_evaluation;
--rollback DROP FUNCTION agent_task_event_on_dispatch_evaluation();

--changeset ai-author:0194-agent-task-event-retry-trigger splitStatements:false
-- A retry of the chain (a run reserved after a failed one): scheduled with the class the parent failed with; and escalated when it moves to
-- a stronger profile than any retry of that chain used before.
CREATE FUNCTION agent_task_event_on_retry() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    failure_class TEXT;
    earlier_level INTEGER;
BEGIN
    SELECT class INTO failure_class FROM agent_run_failure WHERE run_id = NEW.parent_run_id;
    PERFORM agent_task_event_add(NEW.task_id, 'retry_scheduled', NEW.child_run_id, NULL,
        jsonb_build_object('attempt', NEW.attempt, 'parent_run_id', NEW.parent_run_id, 'profile_id', NEW.profile_id,
                           'profile_version', NEW.profile_version, 'failure_class', failure_class));
    SELECT COALESCE(max(escalation_level), 0) INTO earlier_level FROM managed_job_retry WHERE intent_id = NEW.intent_id AND id <> NEW.id;
    IF NEW.escalation_level > earlier_level THEN
        PERFORM agent_task_event_add(NEW.task_id, 'escalated', NEW.child_run_id, NULL,
            jsonb_build_object('from_profile_id', NEW.root_profile_id, 'profile_id', NEW.profile_id, 'profile_version', NEW.profile_version,
                               'escalation_level', NEW.escalation_level));
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER agent_task_event_retry_trigger
    AFTER INSERT ON managed_job_retry
    FOR EACH ROW EXECUTE FUNCTION agent_task_event_on_retry();

--rollback DROP TRIGGER agent_task_event_retry_trigger ON managed_job_retry;
--rollback DROP FUNCTION agent_task_event_on_retry();
