--liquibase formatted sql

-- Backlog item 9 (tasks/impr_and_errors.md's own "Наброски" list):
-- "Планирование задач для агентов" -- scoped down (per explicit user
-- decision, this session) to a flat, repo-scoped task queue: no
-- dependency graph, no automatic decomposition -- just a real place to
-- park work items that multiple AI agents can pull from without
-- colliding. `claim_task` (apps/server::agent_tasks /
-- crates/agentgw) is an atomic `open -> in_progress` compare-and-swap
-- keyed on this row's own `status` column, so two agents racing to
-- claim the same task never both succeed.

--changeset ai-author:0062-agent-task
CREATE TABLE agent_task (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'in_progress', 'done', 'cancelled')),
    priority TEXT NOT NULL DEFAULT 'normal' CHECK (priority IN ('low', 'normal', 'high', 'urgent')),
    claimed_by TEXT,
    claimed_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    author_subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The queue's own primary read pattern: "what's open on this repo,"
-- newest first.
CREATE INDEX agent_task_repo_id_status_idx ON agent_task (repo_id, status, created_at DESC);

--rollback DROP INDEX agent_task_repo_id_status_idx;
--rollback DROP TABLE agent_task;
