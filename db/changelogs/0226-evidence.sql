--liquibase formatted sql

--changeset ai-author:0226-evidence-table
-- evidence-graph 1.2 (REQ-EVG-001): Evidence is a statement that is made once and never changed: who or what produced it, about which subject,
-- what it says, and the digest of that (EVG-D9). The body is kept here as jsonb (EVG-D2); a table that other things overwrite in place, such as
-- `mr_status_check`, stays as it is and feeds this one. `repository_change_id` and `agent_task_id` are plain references, without a foreign key:
-- a key with `ON DELETE SET NULL` would update the row, and an immutable row cannot be updated (EVG-D8: the link may be missing).
CREATE TABLE evidence (
    id                   UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    digest               TEXT        NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    repo_id              UUID        NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    subject_kind         TEXT        NOT NULL CHECK (subject_kind IN ('commit', 'agent_run')),
    subject_ref          TEXT        NOT NULL CHECK (octet_length(subject_ref) BETWEEN 1 AND 255),
    predicate_type       TEXT        NOT NULL CHECK (octet_length(predicate_type) BETWEEN 1 AND 128),
    predicate            JSONB       NOT NULL CHECK (jsonb_typeof(predicate) = 'object'),
    produced_by_kind     TEXT        NOT NULL CHECK (produced_by_kind IN ('execution', 'human', 'external_system')),
    produced_by_id       TEXT        NOT NULL CHECK (octet_length(produced_by_id) BETWEEN 1 AND 255),
    repository_change_id UUID,
    agent_task_id        UUID,
    produced_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- EVG-D5: the field exists, nothing writes or checks it yet.
    signature            BYTEA
);

CREATE INDEX evidence_subject_idx ON evidence (repo_id, subject_ref, produced_at DESC);
CREATE INDEX evidence_change_idx ON evidence (repository_change_id, produced_at DESC) WHERE repository_change_id IS NOT NULL;

--rollback DROP TABLE evidence;

--changeset ai-author:0226-evidence-immutable splitStatements:false
-- No UPDATE and no DELETE of an evidence row, from any path: the database refuses, so no writer has to remember to. One delete is legal: the
-- one the repository's own deletion cascades to. By the time that cascade runs, the repository row is already gone, and that is what is checked.
CREATE FUNCTION evidence_reject_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' AND NOT EXISTS (SELECT 1 FROM repository WHERE id = OLD.repo_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'evidence is immutable: % of row % is refused', TG_OP, OLD.id;
END
$$;

CREATE TRIGGER evidence_immutable BEFORE UPDATE OR DELETE ON evidence FOR EACH ROW EXECUTE FUNCTION evidence_reject_change();

--rollback DROP TRIGGER evidence_immutable ON evidence;
--rollback DROP FUNCTION evidence_reject_change();
