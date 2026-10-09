--liquibase formatted sql

-- A review follow-up on an agent-authored proposal is another proposal
-- revision in the original conversation. Preserve the feedback as attributed
-- conversation messages and link the follow-up task to that proposal request
-- before its task-status outbox event can be consumed.
--changeset ai-author:0198-review-follow-up-proposal-context splitStatements:false
CREATE FUNCTION materialize_review_follow_up_proposal_context(p_review_link_id UUID)
RETURNS VOID
LANGUAGE plpgsql
AS $$
DECLARE
    v_follow_up_task_id UUID;
    v_target_repo_id UUID;
    v_mr_id UUID;
    v_mr_status TEXT;
    v_source_branch TEXT;
    v_comment_id UUID;
    v_review_id UUID;
    v_proposal_session_id UUID;
    v_proposal_slug TEXT;
    v_actor_subject TEXT;
    v_feedback_payload JSONB;
    v_instruction TEXT;
    v_client_event_id TEXT;
    v_allocated_sequence BIGINT;
BEGIN
    SELECT task.id,
           task.repo_id,
           mr.id,
           mr.status,
           mr.source_branch,
           link.comment_id,
           link.review_id
      INTO v_follow_up_task_id,
           v_target_repo_id,
           v_mr_id,
           v_mr_status,
           v_source_branch,
           v_comment_id,
           v_review_id
      FROM agent_task_review_link link
      JOIN agent_task task ON task.id = link.agent_task_id
      JOIN merge_request mr ON mr.id = link.merge_request_id
     WHERE link.id = p_review_link_id
       AND task.task_kind = 'review_follow_up';

    IF v_follow_up_task_id IS NULL OR v_mr_status <> 'open' THEN
        RETURN;
    END IF;

    SELECT session.id,
           regexp_replace(v_source_branch, '^agent/proposal/[0-9a-fA-F-]{36}/', '')
      INTO v_proposal_session_id,
           v_proposal_slug
      FROM conversation_event proposal
      JOIN conversation_session session ON session.id = proposal.session_id
     WHERE session.repo_id = v_target_repo_id
       AND session.mode = 'intent'
       AND proposal.kind = 'provenance'
       AND proposal.payload->>'action' IN ('proposal_created', 'proposal_updated')
       AND proposal.payload->>'merge_request_id' = v_mr_id::TEXT
       AND proposal.payload->>'branch' = v_source_branch
       AND v_source_branch LIKE 'agent/proposal/' || session.id::TEXT || '/%'
     ORDER BY proposal.sequence DESC
     LIMIT 1;

    IF v_proposal_session_id IS NULL
       OR v_proposal_slug IS NULL
       OR v_proposal_slug = v_source_branch
       OR NOT EXISTS (
           SELECT 1 FROM conversation_proposal_request original
            WHERE original.session_id = v_proposal_session_id
              AND original.agent_task_id <> v_follow_up_task_id
       ) THEN
        RETURN;
    END IF;

    IF v_comment_id IS NOT NULL THEN
        SELECT comment.author_subject,
               jsonb_build_object(
                   'text', format('Review feedback for MR %s: %s', v_mr_id, comment.body),
                   'review_comment_id', comment.id,
                   'file_path', comment.file_path,
                   'line', comment.line
               )
          INTO v_actor_subject, v_feedback_payload
          FROM commit_comment comment
         WHERE comment.id = v_comment_id;
    ELSE
        SELECT review.reviewer_subject,
               jsonb_build_object(
                   'text', format('Review submitted %s for MR %s.', review.state, v_mr_id),
                   'review_id', review.id,
                   'review_state', review.state
               )
          INTO v_actor_subject, v_feedback_payload
          FROM mr_review review
         WHERE review.id = v_review_id;
    END IF;

    IF v_actor_subject IS NULL OR v_feedback_payload IS NULL THEN
        RETURN;
    END IF;

    v_client_event_id := 'review-follow-up:' || p_review_link_id::TEXT;
    SELECT session_row.next_sequence
      INTO v_allocated_sequence
      FROM conversation_session AS session_row
     WHERE session_row.id = v_proposal_session_id
     FOR UPDATE;

    IF v_allocated_sequence IS NULL THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM conversation_event event
         WHERE event.session_id = v_proposal_session_id
           AND event.client_event_id = v_client_event_id
    ) THEN
        INSERT INTO conversation_event (
            session_id, sequence, client_event_id, kind, actor_subject, payload
        )
        VALUES (v_proposal_session_id, v_allocated_sequence, v_client_event_id, 'message', v_actor_subject, v_feedback_payload);
        UPDATE conversation_session AS session_row
           SET next_sequence = v_allocated_sequence + 1,
               updated_at = now()
         WHERE session_row.id = v_proposal_session_id;
    END IF;

    v_instruction := format(
        'Revise the existing proposal "%s" for MR %s according to the review feedback in this conversation.',
        v_proposal_slug,
        v_mr_id
    );

    INSERT INTO conversation_proposal_request (
        session_id, agent_task_id, client_event_id, requested_by, instruction
    )
    VALUES (
        v_proposal_session_id,
        v_follow_up_task_id,
        'review-follow-up:' || v_follow_up_task_id::TEXT,
        v_actor_subject,
        v_instruction
    )
    ON CONFLICT (agent_task_id) DO NOTHING;
END;
$$;

CREATE FUNCTION agent_task_review_follow_up_proposal_context()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM materialize_review_follow_up_proposal_context(NEW.id);
    RETURN NEW;
END;
$$;

CREATE TRIGGER agent_task_review_follow_up_proposal_context_trg
AFTER INSERT ON agent_task_review_link
FOR EACH ROW
EXECUTE FUNCTION agent_task_review_follow_up_proposal_context();

-- Backfill active proposal follow-ups from their durable review links. Each
-- imported message and proposal-request link has a stable idempotency key.
DO $$
DECLARE
    v_review_link_id UUID;
BEGIN
    FOR v_review_link_id IN
        SELECT link.id
          FROM agent_task_review_link link
          JOIN agent_task task ON task.id = link.agent_task_id
         WHERE task.task_kind = 'review_follow_up'
           AND task.status IN ('open', 'in_progress')
    LOOP
        PERFORM materialize_review_follow_up_proposal_context(v_review_link_id);
    END LOOP;
END;
$$;

--rollback DROP TRIGGER agent_task_review_follow_up_proposal_context_trg ON agent_task_review_link;
--rollback DROP FUNCTION agent_task_review_follow_up_proposal_context();
--rollback DROP FUNCTION materialize_review_follow_up_proposal_context(UUID);
