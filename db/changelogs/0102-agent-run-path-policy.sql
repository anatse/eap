--liquibase formatted sql

-- `repo-scoped-agent-path-policy` task 1.1 (REQ-AEP-002). Which path globs
-- a LOW/MEDIUM-risk Agent Run may write is, today, a single deployment-wide
-- value (`APP_AGENT_RUN_ALLOWED_PATH_GLOBS`, read once at server boot).
-- This table lets a repository (or an organization ancestor) override that
-- value for itself, resolved across the same three levels the working
-- agreement and agent-write-trace policy already use: repository overrides
-- organization overrides deployment, nearest organization ancestor wins.
--
-- Own table, same shape as `0099-agent-write-trace-policy.sql` (itself
-- following `0098-working-agreement-declaration.sql`) -- checked again here,
-- not assumed: still no settings row on `repository`/`organization` to fold
-- an array column into. `deployment` scope is included even though the env
-- var already covers that level today, so a later "manage the deployment
-- default through this same table instead of an env var" need is not a
-- second migration.
--
-- The fallback when NO row is declared at any level is the existing
-- deployment env var's own value -- that is the resolver's fallback in
-- `crates/metadata`, not a column DEFAULT here, so "absent" and "explicitly
-- set to the same value" stay distinguishable.
--
-- `organization` holds synthetic per-repository nodes (`repo_id IS NOT
-- NULL`, `0039`); an organization-scope row and every admin listing must
-- filter `repo_id IS NULL`, else the same setting gets two spellings at the
-- repository level. Resolution walks real org ancestors only.

--changeset ai-author:0102-agent-run-path-policy
CREATE TABLE agent_run_path_policy (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    scope TEXT NOT NULL CHECK (scope IN ('deployment', 'organization', 'repository')),
    org_id UUID REFERENCES organization(id) ON DELETE CASCADE,
    repo_id UUID REFERENCES repository(id) ON DELETE CASCADE,
    allowed_path_globs TEXT[] NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by TEXT,
    CHECK (
        (scope = 'deployment'   AND org_id IS NULL     AND repo_id IS NULL) OR
        (scope = 'organization' AND org_id IS NOT NULL AND repo_id IS NULL) OR
        (scope = 'repository'   AND org_id IS NULL     AND repo_id IS NOT NULL)
    ),
    CHECK (cardinality(allowed_path_globs) > 0)
);

-- One row per scope target: one deployment-wide row, one per organization
-- node, one per repository.
CREATE UNIQUE INDEX agent_run_path_policy_repo ON agent_run_path_policy (repo_id) WHERE scope = 'repository';
CREATE UNIQUE INDEX agent_run_path_policy_org ON agent_run_path_policy (org_id) WHERE scope = 'organization';
CREATE UNIQUE INDEX agent_run_path_policy_deployment ON agent_run_path_policy ((true)) WHERE scope = 'deployment';

--rollback DROP TABLE agent_run_path_policy;
