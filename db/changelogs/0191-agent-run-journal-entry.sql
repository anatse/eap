--liquibase formatted sql

--changeset ai-author:0191-agent-run-journal-entry
-- agent-images-and-run-journal 2.2 (REQ-ARJ-002, REQ-ARJ-003, REQ-ARJ-006): the index of the detailed journal of a managed run. The
-- body of an entry (a model request, a response, a tool call, a note) lives in the BlobStore under `blob_key`; only this index is
-- in Postgres. One row per (run, seq): a retry of the same entry finds the row and writes nothing. `content_sha256` is the hash of
-- the stored (masked, possibly truncated) body, so a retry with the same content is told apart from a different body for the same seq.
-- This is not `agent_run_event` (0164): that is a short fixed list of milestones, this is the full content of the work.
CREATE TABLE agent_run_journal_entry (
    run_id              UUID        NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    seq                 INTEGER     NOT NULL CHECK (seq >= 1),
    kind                TEXT        NOT NULL CHECK (kind IN ('model_request', 'model_response', 'tool_call', 'note')),
    round               INTEGER     CHECK (round IS NULL OR round >= 0),
    recorded_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    size_bytes          INTEGER     NOT NULL CHECK (size_bytes >= 0),
    original_size_bytes INTEGER     NOT NULL CHECK (original_size_bytes >= 0),
    truncated           BOOLEAN     NOT NULL DEFAULT false,
    content_sha256      TEXT        NOT NULL,
    blob_key            TEXT        NOT NULL,
    PRIMARY KEY (run_id, seq)
);
CREATE INDEX agent_run_journal_entry_recorded_at ON agent_run_journal_entry (recorded_at);

--rollback DROP TABLE agent_run_journal_entry;
