--liquibase formatted sql

--changeset ai-author:0266-ai-review-advisory-follow-up
-- The AI review check owns automated merge blocking. Its inline notes retain issue discussion state.
DROP TRIGGER commit_comment_review_follow_up_trg ON commit_comment;
CREATE TRIGGER commit_comment_review_follow_up_trg
AFTER INSERT ON commit_comment
FOR EACH ROW
WHEN (NEW.category = 'issue' AND (
    NEW.author_kind = 'agent'
    AND NEW.grant_id IS NULL
    AND NEW.agent_run_id IS NULL
    AND NEW.body LIKE '%<!-- ai-review-inline:%'
) IS NOT TRUE)
EXECUTE FUNCTION agent_task_review_comment_follow_up();

--rollback DROP TRIGGER commit_comment_review_follow_up_trg ON commit_comment;
--rollback CREATE TRIGGER commit_comment_review_follow_up_trg AFTER INSERT ON commit_comment FOR EACH ROW EXECUTE FUNCTION agent_task_review_comment_follow_up();
