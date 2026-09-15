-- Agent work continuity 2.1: an immutable checkpoint manifest and the
-- externally stored artifacts it makes available for cold recovery.
--changeset ai-author:0110-agent-checkpoint
CREATE TABLE agent_checkpoint (
    id UUID PRIMARY KEY,
    run_id UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    task_id UUID NOT NULL REFERENCES agent_task(id) ON DELETE CASCADE,
    workspace_id UUID REFERENCES agent_workspace(id) ON DELETE SET NULL,
    context_pack_id UUID REFERENCES context_pack(id) ON DELETE SET NULL,
    schema_version INTEGER NOT NULL CHECK (schema_version > 0),
    state TEXT NOT NULL CHECK (state IN ('PENDING', 'PUBLISHED', 'CORRUPT', 'EXPIRED')),
    manifest JSONB NOT NULL,
    manifest_hash TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX agent_checkpoint_run_created_idx ON agent_checkpoint (run_id, created_at DESC);
CREATE INDEX agent_checkpoint_task_created_idx ON agent_checkpoint (task_id, created_at DESC);

CREATE FUNCTION reject_agent_checkpoint_mutation() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'agent_checkpoint is immutable';
END;
$$;

CREATE TRIGGER agent_checkpoint_immutable
    BEFORE UPDATE OR DELETE ON agent_checkpoint
    FOR EACH ROW EXECUTE FUNCTION reject_agent_checkpoint_mutation();

CREATE TABLE agent_checkpoint_artifact (
    checkpoint_id UUID NOT NULL REFERENCES agent_checkpoint(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    blob_key TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    size_bytes BIGINT NOT NULL CHECK (size_bytes >= 0),
    file_mode INTEGER NOT NULL CHECK (file_mode >= 0),
    is_deleted BOOLEAN NOT NULL DEFAULT false,
    required BOOLEAN NOT NULL DEFAULT true,
    content_type TEXT,
    PRIMARY KEY (checkpoint_id, path)
);

--rollback DROP TABLE agent_checkpoint_artifact;
--rollback DROP TRIGGER agent_checkpoint_immutable ON agent_checkpoint;
--rollback DROP FUNCTION reject_agent_checkpoint_mutation();
--rollback DROP INDEX agent_checkpoint_task_created_idx;
--rollback DROP INDEX agent_checkpoint_run_created_idx;
--rollback DROP TABLE agent_checkpoint;
