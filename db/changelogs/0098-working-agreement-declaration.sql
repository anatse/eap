--liquibase formatted sql

-- `add-working-agreement-tool` tasks 1.10/1.11: the platform-side channel
-- for a repository's working agreement (REQ-AGENT-SDD-033/034). The other
-- channel is `openspec/config.yaml` in the repository itself; this table is
-- for repositories that have not adopted that format, and for
-- organization- and deployment-wide defaults.
--
-- One row is one "slot": `artifact_type IS NULL` is the general `context`,
-- a value is the rule for that artifact type. `scope` says which of the
-- three levels REQ-AGENT-SDD-033 names the row belongs to, and exactly one
-- of `org_id`/`repo_id` is set to match (deployment sets neither).
--
-- Resolution, most-specific-first: the file channel wins over any row here;
-- among rows, repository beats the nearest organization ancestor beats a
-- more distant ancestor beats deployment -- the same `o.path @> ro.path
-- ORDER BY nlevel(o.path) DESC` idiom `org_branch_protection_default`
-- (0059) and `org_role_binding` inheritance already use. Rule by rule: a
-- repository declaring one slot keeps every other slot inherited.

--changeset ai-author:0098-working-agreement-declaration
CREATE TABLE working_agreement_declaration (
    id UUID NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    scope TEXT NOT NULL CHECK (scope IN ('deployment', 'organization', 'repository')),
    org_id UUID REFERENCES organization(id) ON DELETE CASCADE,
    repo_id UUID REFERENCES repository(id) ON DELETE CASCADE,
    artifact_type TEXT,
    text TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (
        (scope = 'deployment'   AND org_id IS NULL     AND repo_id IS NULL) OR
        (scope = 'organization' AND org_id IS NOT NULL AND repo_id IS NULL) OR
        (scope = 'repository'   AND org_id IS NULL     AND repo_id IS NOT NULL)
    )
);

-- One row per (scope target, slot). NULLS NOT DISTINCT (PG15+) so the
-- single `context` slot per target is genuinely unique, not "any number of
-- NULL artifact_type rows".
CREATE UNIQUE INDEX working_agreement_declaration_repo_slot
    ON working_agreement_declaration (repo_id, artifact_type) NULLS NOT DISTINCT
    WHERE scope = 'repository';
CREATE UNIQUE INDEX working_agreement_declaration_org_slot
    ON working_agreement_declaration (org_id, artifact_type) NULLS NOT DISTINCT
    WHERE scope = 'organization';
CREATE UNIQUE INDEX working_agreement_declaration_deployment_slot
    ON working_agreement_declaration (artifact_type) NULLS NOT DISTINCT
    WHERE scope = 'deployment';

--rollback DROP TABLE working_agreement_declaration;
