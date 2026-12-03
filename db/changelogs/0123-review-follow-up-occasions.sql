--liquibase formatted sql

-- review-work-items task 2.4 / REQ-CR-010:
-- keep the identity of each feedback occasion independently from the
-- generated follow-up task. The active-task unique index from 0109 prevents
-- concurrent work duplication, but it cannot recognise a late duplicate
-- after the task has been completed.

--changeset ai-author:0123-review-follow-up-occasions splitStatements:false
CREATE TABLE agent_task_review_link (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    agent_task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    merge_request_id UUID NOT NULL REFERENCES merge_request(id) ON DELETE CASCADE,
    occasion_key TEXT NOT NULL,
    comment_id UUID REFERENCES commit_comment(id) ON DELETE CASCADE,
    review_id UUID REFERENCES mr_review(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT agent_task_review_link_one_source_chk
        CHECK ((comment_id IS NULL) <> (review_id IS NULL)),
    CONSTRAINT agent_task_review_link_occasion_uq
        UNIQUE (merge_request_id, occasion_key)
);

CREATE INDEX agent_task_review_link_task_idx
    ON agent_task_review_link (agent_task_id);
CREATE INDEX agent_task_review_link_comment_idx
    ON agent_task_review_link (comment_id)
    WHERE comment_id IS NOT NULL;
CREATE INDEX agent_task_review_link_review_idx
    ON agent_task_review_link (review_id)
    WHERE review_id IS NOT NULL;

CREATE OR REPLACE FUNCTION ensure_review_follow_up(
    p_repo_id UUID,
    p_merge_request_id UUID,
    p_author_subject TEXT,
    p_occasion_key TEXT,
    p_comment_id UUID DEFAULT NULL,
    p_review_id UUID DEFAULT NULL
) RETURNS UUID
LANGUAGE plpgsql
AS $$
DECLARE
    existing_task_id UUID;
    follow_up_task_id UUID;
    created_task BOOLEAN := false;
BEGIN
    -- Serialize all occasions for one MR. The durable occasion lookup must
    -- happen before the active-task lookup, otherwise a late duplicate
    -- after completion would incorrectly create a new task.
    PERFORM pg_advisory_xact_lock(
        hashtextextended(p_merge_request_id::text, 0)
    );

    SELECT link.agent_task_id
      INTO existing_task_id
      FROM agent_task_review_link AS link
     WHERE link.merge_request_id = p_merge_request_id
       AND link.occasion_key = p_occasion_key;

    IF existing_task_id IS NOT NULL THEN
        RETURN existing_task_id;
    END IF;

    SELECT task.id
      INTO follow_up_task_id
      FROM agent_task AS task
     WHERE task.repo_id = p_repo_id
       AND task.merge_request_id = p_merge_request_id
       AND task.task_kind = 'review_follow_up'
       AND task.status IN ('open', 'in_progress', 'blocked')
     ORDER BY task.created_at, task.id
     LIMIT 1
     FOR UPDATE;

    IF follow_up_task_id IS NULL THEN
        INSERT INTO agent_task (
            repo_id,
            title,
            description,
            priority,
            author_subject,
            merge_request_id,
            task_kind
        )
        VALUES (
            p_repo_id,
            'Ответить на отзыв по MR ' || p_merge_request_id,
            'Обработать запрос изменений или замечание категории issue по merge request ' || p_merge_request_id || '.',
            'normal',
            p_author_subject,
            p_merge_request_id,
            'review_follow_up'
        )
        RETURNING id INTO follow_up_task_id;
        created_task := true;
    END IF;

    INSERT INTO agent_task_review_link (
        agent_task_id,
        merge_request_id,
        occasion_key,
        comment_id,
        review_id
    )
    VALUES (
        follow_up_task_id,
        p_merge_request_id,
        p_occasion_key,
        p_comment_id,
        p_review_id
    )
    ON CONFLICT (merge_request_id, occasion_key) DO NOTHING;

    IF created_task THEN
        INSERT INTO outbox (repo_id, topic, event_key, payload)
        SELECT task.repo_id,
               'task-status-changed',
               task.id::text,
               jsonb_build_object(
                   'task_id', task.id::text,
                   'repo_id', task.repo_id::text,
                   'title', task.title,
                   'old_status', 'created',
                   'new_status', task.status,
                   'claimed_by', task.claimed_by,
                   'skill_tags', COALESCE(task.skill_tags, ARRAY[]::TEXT[]),
                   'occurred_at', task.updated_at
               )
          FROM agent_task AS task
         WHERE task.id = follow_up_task_id;
    END IF;

    RETURN follow_up_task_id;
END;
$$;

CREATE OR REPLACE FUNCTION agent_task_review_comment_follow_up()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    target_repo_id UUID;
    mr_author_subject TEXT;
BEGIN
    -- A reply belongs to the existing discussion and is not a new issue.
    IF NEW.mr_id IS NULL
       OR NEW.category <> 'issue'
       OR NEW.parent_id IS NOT NULL THEN
        RETURN NEW;
    END IF;

    SELECT mr.target_repo_id, mr.author_subject
      INTO target_repo_id, mr_author_subject
      FROM merge_request AS mr
     WHERE mr.id = NEW.mr_id;

    IF target_repo_id IS NOT NULL THEN
        PERFORM ensure_review_follow_up(
            target_repo_id,
            NEW.mr_id,
            mr_author_subject,
            'comment:' || NEW.id,
            NEW.id,
            NULL
        );
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER commit_comment_review_follow_up_trg
AFTER INSERT ON commit_comment
FOR EACH ROW
EXECUTE FUNCTION agent_task_review_comment_follow_up();

CREATE OR REPLACE FUNCTION agent_task_review_submission_follow_up()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    target_repo_id UUID;
    mr_author_subject TEXT;
BEGIN
    IF NEW.state <> 'changes_requested'
       OR (TG_OP = 'UPDATE' AND OLD.state = NEW.state) THEN
        RETURN NEW;
    END IF;

    SELECT mr.target_repo_id, mr.author_subject
      INTO target_repo_id, mr_author_subject
      FROM merge_request AS mr
     WHERE mr.id = NEW.mr_id;

    IF target_repo_id IS NOT NULL THEN
        PERFORM ensure_review_follow_up(
            target_repo_id,
            NEW.mr_id,
            mr_author_subject,
            'review:' || NEW.id || ':' || NEW.submitted_at,
            NULL,
            NEW.id
        );
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER mr_review_follow_up_trg
AFTER INSERT OR UPDATE OF state, submitted_at ON mr_review
FOR EACH ROW
EXECUTE FUNCTION agent_task_review_submission_follow_up();

CREATE OR REPLACE FUNCTION agent_task_review_reopen_follow_up()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    target_repo_id UUID;
    mr_id UUID;
    mr_author_subject TEXT;
BEGIN
    IF NEW.to_state <> 'open' THEN
        RETURN NEW;
    END IF;

    SELECT comment.repo_id, comment.mr_id, mr.author_subject
      INTO target_repo_id, mr_id, mr_author_subject
      FROM commit_comment AS comment
      JOIN merge_request AS mr ON mr.id = comment.mr_id
     WHERE comment.id = NEW.comment_id
       AND comment.mr_id IS NOT NULL;

    IF target_repo_id IS NOT NULL THEN
        PERFORM ensure_review_follow_up(
            target_repo_id,
            mr_id,
            mr_author_subject,
            'reopen:' || NEW.id,
            NEW.comment_id,
            NULL
        );
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER commit_comment_review_reopen_follow_up_trg
AFTER INSERT ON commit_comment_review_history
FOR EACH ROW
EXECUTE FUNCTION agent_task_review_reopen_follow_up();

-- Existing issue comments predate the occasion link. Preserve their current
-- follow-up semantics and make those occasions durable before new writes
-- begin using the triggers above. Replies are intentionally excluded.
DO $$
DECLARE
    issue_comment RECORD;
    target_repo_id UUID;
    mr_author_subject TEXT;
BEGIN
    FOR issue_comment IN
        SELECT comment.id, comment.mr_id
          FROM commit_comment AS comment
         WHERE comment.mr_id IS NOT NULL
           AND comment.category = 'issue'
           AND comment.parent_id IS NULL
    LOOP
        SELECT mr.target_repo_id, mr.author_subject
          INTO target_repo_id, mr_author_subject
          FROM merge_request AS mr
         WHERE mr.id = issue_comment.mr_id;

        IF target_repo_id IS NOT NULL THEN
            PERFORM ensure_review_follow_up(
                target_repo_id,
                issue_comment.mr_id,
                mr_author_subject,
                'legacy-comment:' || issue_comment.id,
                issue_comment.id,
                NULL
            );
        END IF;
    END LOOP;
END;
$$;

--rollback DROP TRIGGER commit_comment_review_reopen_follow_up_trg ON commit_comment_review_history;
--rollback DROP TRIGGER mr_review_follow_up_trg ON mr_review;
--rollback DROP TRIGGER commit_comment_review_follow_up_trg ON commit_comment;
--rollback DROP FUNCTION agent_task_review_reopen_follow_up();
--rollback DROP FUNCTION agent_task_review_submission_follow_up();
--rollback DROP FUNCTION agent_task_review_comment_follow_up();
--rollback DROP FUNCTION ensure_review_follow_up(UUID, UUID, TEXT, TEXT, UUID, UUID);
--rollback DROP INDEX agent_task_review_link_review_idx;
--rollback DROP INDEX agent_task_review_link_comment_idx;
--rollback DROP INDEX agent_task_review_link_task_idx;
--rollback DROP TABLE agent_task_review_link;
