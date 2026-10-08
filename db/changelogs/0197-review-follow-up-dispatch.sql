--liquibase formatted sql

-- review-work-items task 2.4 / REQ-CR-010: a review follow-up created by
-- the database trigger must be a planned, traceable task the controller can
-- route. The original task-status event is written inside that trigger, so
-- enrich it at the outbox boundary shared by REST, MCP and database callers.
--changeset ai-author:0197-review-follow-up-dispatch splitStatements:false
CREATE FUNCTION agent_task_review_follow_up_trace()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    operations_change_id UUID;
    source_branch TEXT;
BEGIN
    IF NEW.task_kind <> 'review_follow_up' THEN
        RETURN NEW;
    END IF;

    INSERT INTO repository_change (id, repo_id, kind, status)
    VALUES (gen_random_uuid(), NEW.repo_id, 'operations', 'IN_PROGRESS')
    ON CONFLICT (repo_id) WHERE kind = 'operations' DO NOTHING;

    SELECT id
      INTO operations_change_id
      FROM repository_change
     WHERE repo_id = NEW.repo_id
       AND kind = 'operations';

    IF NEW.repository_change_id IS NULL THEN
        NEW.repository_change_id := operations_change_id;
    END IF;

    SELECT mr.source_branch
      INTO source_branch
      FROM merge_request mr
     WHERE mr.id = NEW.merge_request_id;

    IF COALESCE(cardinality(NEW.skill_tags), 0) = 0
       AND source_branch LIKE 'agent/proposal/%' THEN
        NEW.skill_tags := ARRAY['propose']::TEXT[];
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER agent_task_review_follow_up_trace_trg
BEFORE INSERT ON agent_task
FOR EACH ROW
EXECUTE FUNCTION agent_task_review_follow_up_trace();

CREATE FUNCTION outbox_review_follow_up_dispatch_ready()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    task_kind TEXT;
    task_tags TEXT[];
BEGIN
    IF NEW.topic <> 'task-status-changed'
       OR NEW.payload->>'old_status' <> 'created'
       OR NEW.payload->>'new_status' <> 'open' THEN
        RETURN NEW;
    END IF;

    SELECT task.task_kind, task.skill_tags
      INTO task_kind, task_tags
      FROM agent_task task
     WHERE task.id = (NEW.payload->>'task_id')::UUID;

    IF task_kind = 'review_follow_up' THEN
        NEW.payload := NEW.payload || jsonb_build_object(
            'coding_ready', TRUE,
            'skill_tags', COALESCE(task_tags, ARRAY[]::TEXT[])
        );
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER outbox_review_follow_up_dispatch_ready_trg
BEFORE INSERT ON outbox
FOR EACH ROW
EXECUTE FUNCTION outbox_review_follow_up_dispatch_ready();

-- Repair already-open follow-ups. Operations is the trace for this ad-hoc
-- work; a proposal branch uses the existing propose profile role. Kept as a
-- callable idempotent function so the migration itself can be exercised by tests.
CREATE FUNCTION repair_review_follow_up_dispatch()
RETURNS VOID
LANGUAGE plpgsql
AS $$
BEGIN
    INSERT INTO repository_change (id, repo_id, kind, status)
    SELECT gen_random_uuid(), task.repo_id, 'operations', 'IN_PROGRESS'
      FROM agent_task task
     WHERE task.task_kind = 'review_follow_up'
    ON CONFLICT (repo_id) WHERE kind = 'operations' DO NOTHING;

    UPDATE agent_task task
       SET repository_change_id = COALESCE(task.repository_change_id, operations.id),
           skill_tags = CASE
               WHEN COALESCE(cardinality(task.skill_tags), 0) = 0
                AND mr.source_branch LIKE 'agent/proposal/%'
               THEN ARRAY['propose']::TEXT[]
               ELSE task.skill_tags
           END
      FROM merge_request mr,
           repository_change operations
     WHERE task.task_kind = 'review_follow_up'
       AND task.merge_request_id = mr.id
       AND operations.repo_id = task.repo_id
       AND operations.kind = 'operations'
       AND task.repository_change_id IS NULL;

    -- Refresh unsent first events in place and replay exactly once for a live
    -- task whose first event was already sent or lost before the controller saw it.
    UPDATE outbox event
       SET payload = event.payload || jsonb_build_object(
           'coding_ready', TRUE,
           'skill_tags', task.skill_tags
       )
      FROM agent_task task
     WHERE event.topic = 'task-status-changed'
       AND event.event_key = task.id::TEXT
       AND event.payload->>'old_status' = 'created'
       AND event.payload->>'new_status' = 'open'
       AND task.task_kind = 'review_follow_up'
       AND event.sent_at IS NULL;

    INSERT INTO outbox (repo_id, topic, event_key, payload)
    SELECT task.repo_id,
           'task-status-changed',
           'review-follow-up-replay:' || task.id::TEXT,
           jsonb_build_object(
               'task_id', task.id::TEXT,
               'repo_id', task.repo_id::TEXT,
               'title', task.title,
               'old_status', 'created',
               'new_status', task.status,
               'claimed_by', task.claimed_by,
               'skill_tags', task.skill_tags,
               'coding_ready', TRUE,
               'occurred_at', task.updated_at
           )
      FROM agent_task task
     WHERE task.task_kind = 'review_follow_up'
       AND task.status = 'open'
       AND task.repository_change_id IS NOT NULL
       AND NOT EXISTS (
           SELECT 1 FROM managed_job_intent intent WHERE intent.task_id = task.id
       )
       AND NOT EXISTS (
           SELECT 1 FROM outbox replay
            WHERE replay.repo_id = task.repo_id
              AND replay.topic = 'task-status-changed'
              AND replay.event_key = 'review-follow-up-replay:' || task.id::TEXT
       );
END;
$$;

SELECT repair_review_follow_up_dispatch();

--rollback DROP TRIGGER outbox_review_follow_up_dispatch_ready_trg ON outbox;
--rollback DROP FUNCTION outbox_review_follow_up_dispatch_ready();
--rollback DROP TRIGGER agent_task_review_follow_up_trace_trg ON agent_task;
--rollback DROP FUNCTION agent_task_review_follow_up_trace();
--rollback DROP FUNCTION repair_review_follow_up_dispatch();
