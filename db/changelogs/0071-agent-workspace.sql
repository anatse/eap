--liquibase formatted sql

-- Phase 9d-2: durable coordination state for an agent workspace. Git refs
-- remain the source of truth for branch contents; these rows record which
-- workspace requested which branch and make partial cross-repository work
-- observable and retryable.
--changeset ai-author:0071-agent-workspace
CREATE TABLE agent_workspace (
    id UUID PRIMARY KEY,
    system_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    spec_change_id UUID NOT NULL REFERENCES spec_change(id) ON DELETE CASCADE,
    workspace_key TEXT NOT NULL,
    branch_prefix TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('CREATING', 'READY', 'PARTIAL', 'FAILED')),
    created_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (system_id, spec_change_id, workspace_key)
);

CREATE TABLE agent_workspace_repository (
    workspace_id UUID NOT NULL REFERENCES agent_workspace(id) ON DELETE CASCADE,
    repository_change_id UUID NOT NULL,
    repo_id UUID NOT NULL,
    branch_name TEXT NOT NULL,
    baseline_sha TEXT,
    status TEXT NOT NULL CHECK (status IN ('PENDING', 'CREATED', 'FAILED')),
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (workspace_id, repo_id),
    UNIQUE (workspace_id, repository_change_id)
);

CREATE INDEX agent_workspace_system_change_idx ON agent_workspace(system_id, spec_change_id);
CREATE INDEX agent_workspace_repository_repo_idx ON agent_workspace_repository(repo_id);

--rollback DROP INDEX agent_workspace_repository_repo_idx;
--rollback DROP INDEX agent_workspace_system_change_idx;
--rollback DROP TABLE agent_workspace_repository;
--rollback DROP TABLE agent_workspace;
