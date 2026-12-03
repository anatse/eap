-- agent-profiles-and-access task 2.5 (REQ-APA-009): keep the authentication
-- row only for a bounded period after revocation, while preserving the
-- attribution facts needed by audits without retaining a credential hash.
--liquibase formatted sql

--changeset ai-author:0136-agent-run-grant-retention
CREATE TABLE agent_run_grant_retention (
    subject TEXT PRIMARY KEY,
    retention_days INTEGER NOT NULL CHECK (retention_days BETWEEN 2 AND 36500),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE agent_run_grant_audit (
    grant_id UUID PRIMARY KEY,
    subject TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind = 'agent'),
    agent_run_id UUID NOT NULL,
    scope_repo_ids UUID[],
    scope_path_globs TEXT[],
    scope_tool_allowlist TEXT[],
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ NOT NULL,
    archived_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE FUNCTION reject_agent_run_grant_audit_mutation() RETURNS trigger
    LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'agent_run_grant_audit is append-only';
END;
$$;

CREATE TRIGGER agent_run_grant_audit_append_only
    BEFORE UPDATE OR DELETE ON agent_run_grant_audit
    FOR EACH ROW EXECUTE FUNCTION reject_agent_run_grant_audit_mutation();

CREATE INDEX personal_access_token_revoked_agent_run_idx
    ON personal_access_token (revoked_at, id)
    WHERE agent_run_id IS NOT NULL AND revoked_at IS NOT NULL;

-- 0120 intended to preserve a comment's grant-name snapshot after its PAT
-- FK is cleared. Its equality check prevented that intended SET NULL path.
ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_grant_snapshot_chk;
ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_grant_snapshot_chk
    CHECK (grant_id IS NULL OR grant_name_snapshot IS NOT NULL);

--rollback ALTER TABLE commit_comment DROP CONSTRAINT commit_comment_grant_snapshot_chk;
--rollback ALTER TABLE commit_comment ADD CONSTRAINT commit_comment_grant_snapshot_chk CHECK ((grant_id IS NULL) = (grant_name_snapshot IS NULL));
--rollback DROP INDEX personal_access_token_revoked_agent_run_idx;
--rollback DROP TRIGGER agent_run_grant_audit_append_only ON agent_run_grant_audit;
--rollback DROP FUNCTION reject_agent_run_grant_audit_mutation();
--rollback DROP TABLE agent_run_grant_audit;
--rollback DROP TABLE agent_run_grant_retention;
