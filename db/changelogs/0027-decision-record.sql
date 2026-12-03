--liquibase formatted sql

-- Phase 7 (7D, `ARCHITECTURE.md` §4.13's rationale graph -- "why does this
-- commit/MR look like this" as a traversable graph over mostly-existing
-- data (commit -> MR -> review -> task reference), plus one genuinely new
-- node/table for the "why" itself). Owned directly by `crates/intelligence`
-- via raw sqlx, the same "domain-specific table owned by its first real
-- caller" convention `code_symbol_occurrence` (7B) and `agent_provenance`
-- (7E) already use -- no new `metadata` trait for this.
--
-- A decision record must attach to something real: either a specific
-- commit sha (rationale for why a change was made the way it was) or an
-- MR (rationale for a review/design decision spanning the whole change),
-- or both -- never neither, enforced by the CHECK below rather than left
-- as an application-level convention that could silently drift.

--changeset ai-author:0027-decision-record-table
CREATE TABLE decision_record (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    -- The PAT subject that recorded it -- same convention as
    -- `agent_provenance.subject`/every other actor-attribution column.
    author_subject TEXT NOT NULL,
    -- Not a FK to commit_index: a decision can be recorded before the
    -- commit is indexed there, or for a commit outside any indexed
    -- range. The sha is the durable identifier either way.
    commit_sha TEXT,
    mr_id UUID REFERENCES merge_request(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT decision_record_must_attach_to_something CHECK (commit_sha IS NOT NULL OR mr_id IS NOT NULL)
);

-- The two real read patterns `RationaleGraph::rationale_for_commit` needs:
-- decision records attached directly to a sha, and (separately) ones
-- attached to the MR that sha's commit was merged through.
CREATE INDEX decision_record_repo_commit_idx ON decision_record (repo_id, commit_sha);
CREATE INDEX decision_record_mr_id_idx ON decision_record (mr_id);

--rollback DROP INDEX decision_record_mr_id_idx;
--rollback DROP INDEX decision_record_repo_commit_idx;
--rollback DROP TABLE decision_record;
