--liquibase formatted sql

-- Backlog item 10 (tasks/improve_25-08.md): tasks tied to a merge
-- request, separate from ordinary comments -- a reviewer can open a
-- concrete follow-up ("fix the off-by-one on line 42") as a real,
-- assignable/completable `agent_task` row (the same queue
-- `RepoTasksPage`/MCP's claim_task/complete_task already work against),
-- not just leave a comment easy to lose track of. `merge_request_id` is
-- nullable, the same "this task is optionally about X" shape
-- `spec_change_task_id`/`repository_change_id` already established --
-- an ordinary, no-MR task keeps working exactly as before.
--
-- `ON DELETE SET NULL`, matching `0058`'s own reasoning for
-- `merge_request.stacked_on_mr_id` verbatim: no route deletes a
-- `merge_request` row today, but a task tied to one should outlive it as
-- an orphaned-but-real task, not vanish.

--changeset ai-author:0094-agent-task-merge-request-link
ALTER TABLE agent_task ADD COLUMN merge_request_id UUID NULL REFERENCES merge_request(id) ON DELETE SET NULL;
CREATE INDEX agent_task_merge_request_id_idx ON agent_task (merge_request_id) WHERE merge_request_id IS NOT NULL;

--rollback DROP INDEX agent_task_merge_request_id_idx;
--rollback ALTER TABLE agent_task DROP COLUMN merge_request_id;
