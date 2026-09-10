--liquibase formatted sql

-- `agent-writes-carry-their-trace` task 1.5 (REQ-AGENT-SDD-035). Whether
-- an agent-token repository write must carry its Agent Run + adopted-task
-- trace is a setting resolved across the same three levels the working
-- agreement uses (deployment, organization, repository), nearest-ancestor
-- wins, repository overrides organization overrides deployment.
--
-- Own table, not a boolean column on `repository`/`organization`: there is
-- no settings row on either to fold into (checked every changelog), so a
-- column would be two ad-hoc nullable booleans on two core tables with an
-- implicit tri-state and no `updated_at`/`updated_by`. Same CHECK shape as
-- `0098-working-agreement-declaration.sql`; `deployment` scope is included
-- now so a later need for it is not a second migration.
--
-- The default when NO row is declared at any level is "require the trace"
-- -- that is the resolver's fallback in `crates/metadata`, deliberately
-- NOT a column DEFAULT here, so "absent" and "explicitly required" stay
-- distinguishable and the fallback is unit-tested directly.
--
-- `organization` holds synthetic per-repository nodes (`repo_id IS NOT
-- NULL`, `0039`); an organization-scope row and every admin listing must
-- filter `repo_id IS NULL`, else the same setting gets two spellings at
-- the repository level. Resolution walks real org ancestors only.

--changeset ai-author:0099-agent-write-trace-policy
CREATE TABLE agent_write_trace_policy (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    scope TEXT NOT NULL CHECK (scope IN ('deployment', 'organization', 'repository')),
    org_id UUID REFERENCES organization(id) ON DELETE CASCADE,
    repo_id UUID REFERENCES repository(id) ON DELETE CASCADE,
    required BOOLEAN NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by TEXT,
    CHECK (
        (scope = 'deployment'   AND org_id IS NULL     AND repo_id IS NULL) OR
        (scope = 'organization' AND org_id IS NOT NULL AND repo_id IS NULL) OR
        (scope = 'repository'   AND org_id IS NULL     AND repo_id IS NOT NULL)
    )
);

-- One row per scope target: one deployment-wide row, one per organization
-- node, one per repository.
CREATE UNIQUE INDEX agent_write_trace_policy_repo ON agent_write_trace_policy (repo_id) WHERE scope = 'repository';
CREATE UNIQUE INDEX agent_write_trace_policy_org ON agent_write_trace_policy (org_id) WHERE scope = 'organization';
CREATE UNIQUE INDEX agent_write_trace_policy_deployment ON agent_write_trace_policy ((true)) WHERE scope = 'deployment';

--rollback DROP TABLE agent_write_trace_policy;
