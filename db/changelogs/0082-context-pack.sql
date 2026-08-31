-- Pilot Track PT-3: immutable, ACL-filtered context manifest for one run.
--changeset ai-author:0082-context-pack
CREATE TABLE context_pack (
    id UUID PRIMARY KEY,
    run_id UUID NOT NULL UNIQUE REFERENCES agent_run(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    source_sha TEXT NOT NULL,
    manifest JSONB NOT NULL,
    manifest_hash TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX context_pack_repo_created_idx ON context_pack (repo_id, created_at DESC);

ALTER TABLE agent_run
    ADD CONSTRAINT agent_run_context_pack_fk
    FOREIGN KEY (context_pack_id) REFERENCES context_pack(id) ON DELETE SET NULL;

--rollback ALTER TABLE agent_run DROP CONSTRAINT agent_run_context_pack_fk;
--rollback DROP INDEX context_pack_repo_created_idx;
--rollback DROP TABLE context_pack;
