--liquibase formatted sql

-- S2 task 2.1: line identity and immutable binding generations. Existing
-- changes stay on the compatibility line until their historical target is
-- proven by a later, scoped decision.
--changeset ai-author:0252-system-development-context-schema splitStatements:false
CREATE TABLE system_line (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    system_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    line_key TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (system_id, line_key),
    CHECK (line_key IN ('legacy', 'main') OR line_key ~ '^refs/heads/.+')
);

CREATE TABLE system_line_binding_generation (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    line_id UUID NOT NULL REFERENCES system_line(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    ref_name TEXT NOT NULL CHECK (ref_name ~ '^refs/heads/.+'),
    observed_sha TEXT,
    is_current BOOLEAN NOT NULL DEFAULT false,
    continuity TEXT NOT NULL DEFAULT 'UNKNOWN'
        CHECK (continuity IN ('UNKNOWN', 'CONTINUOUS', 'BROKEN')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX system_line_binding_generation_lookup_idx
    ON system_line_binding_generation(line_id, repo_id, created_at DESC);
CREATE UNIQUE INDEX system_line_binding_generation_one_current_idx
    ON system_line_binding_generation(line_id, repo_id) WHERE is_current;

ALTER TABLE spec_change ADD COLUMN line_id UUID REFERENCES system_line(id) ON DELETE CASCADE;
ALTER TABLE spec_change ADD COLUMN historical_target_state TEXT NOT NULL DEFAULT 'CONFIRMED'
    CHECK (historical_target_state IN ('CONFIRMED', 'UNCERTAIN'));
ALTER TABLE spec_change ADD COLUMN active_target_line_id UUID REFERENCES system_line(id) ON DELETE SET NULL;

CREATE FUNCTION spec_change_legacy_line_default() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.line_id IS NULL THEN
        INSERT INTO system_line(system_id, line_key) VALUES (NEW.system_id, 'legacy')
        ON CONFLICT (system_id, line_key) DO NOTHING;
        SELECT id INTO NEW.line_id FROM system_line
        WHERE system_id = NEW.system_id AND line_key = 'legacy';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER spec_change_legacy_line_default_trigger
    BEFORE INSERT ON spec_change FOR EACH ROW EXECUTE FUNCTION spec_change_legacy_line_default();

CREATE FUNCTION block_unconfirmed_change_task_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_state TEXT;
    v_line_id UUID;
    v_active_target UUID;
BEGIN
    IF NEW.spec_change_task_id IS NULL OR (TG_OP = 'UPDATE' AND NEW.status <> 'in_progress' AND NEW.spec_change_task_id IS NOT DISTINCT FROM OLD.spec_change_task_id) THEN
        RETURN NEW;
    END IF;
    SELECT c.historical_target_state, c.line_id, c.active_target_line_id
      INTO v_state, v_line_id, v_active_target
      FROM spec_change_task task JOIN spec_change c ON c.id = task.spec_change_id
     WHERE task.id = NEW.spec_change_task_id;
    IF FOUND AND ((v_state = 'UNCERTAIN' AND v_active_target IS DISTINCT FROM v_line_id) OR (v_active_target IS NOT NULL AND v_active_target <> v_line_id)) THEN
        RAISE EXCEPTION 'change target is uncertain; task writes are disabled until the System owner confirms a compatible target line';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER agent_task_change_target_guard
    BEFORE INSERT OR UPDATE OF status, spec_change_task_id ON agent_task
    FOR EACH ROW EXECUTE FUNCTION block_unconfirmed_change_task_write();

CREATE FUNCTION block_unconfirmed_change_run_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_change_id UUID;
    v_state TEXT;
    v_line_id UUID;
    v_active_target UUID;
BEGIN
    IF NEW.status NOT IN ('created', 'running') THEN
        RETURN NEW;
    END IF;
    v_change_id := NEW.spec_change_id;
    IF v_change_id IS NULL AND NEW.agent_task_id IS NOT NULL THEN
        SELECT task.spec_change_id INTO v_change_id
          FROM agent_task at JOIN spec_change_task task ON task.id = at.spec_change_task_id
         WHERE at.id = NEW.agent_task_id;
    END IF;
    IF v_change_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT historical_target_state, line_id, active_target_line_id
      INTO v_state, v_line_id, v_active_target FROM spec_change WHERE id = v_change_id;
    IF FOUND AND ((v_state = 'UNCERTAIN' AND v_active_target IS DISTINCT FROM v_line_id) OR (v_active_target IS NOT NULL AND v_active_target <> v_line_id)) THEN
        RAISE EXCEPTION 'change target is uncertain; agent runs are disabled until the System owner confirms a compatible target line';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER agent_run_change_target_guard
    BEFORE INSERT OR UPDATE OF status, spec_change_id, agent_task_id ON agent_run
    FOR EACH ROW EXECUTE FUNCTION block_unconfirmed_change_run_write();

CREATE TABLE spec_change_target_evidence (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    spec_change_id UUID NOT NULL REFERENCES spec_change(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    source TEXT NOT NULL CHECK (source IN ('MERGE_REQUEST', 'WORKSPACE', 'SNAPSHOT', 'PROVENANCE')),
    source_id TEXT NOT NULL,
    ref_name TEXT,
    sha TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (spec_change_id, source, source_id, repo_id)
);

CREATE TABLE spec_change_target_decision (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    spec_change_id UUID NOT NULL REFERENCES spec_change(id) ON DELETE CASCADE,
    line_id UUID NOT NULL REFERENCES system_line(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    actor TEXT NOT NULL,
    reason TEXT NOT NULL,
    observed_sha TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (spec_change_id, line_id, repo_id, actor, reason, observed_sha)
);

ALTER TABLE spec_change_snapshot
    ADD COLUMN target_ref TEXT CHECK (target_ref IS NULL OR target_ref ~ '^refs/heads/.+'),
    ADD COLUMN binding_generation_id UUID REFERENCES system_line_binding_generation(id);

-- Backfill is deliberately repeatable: UUIDs and every execution/snapshot
-- row remain untouched; no default branch is used as historical evidence.
--changeset ai-author:0252-system-development-context-backfill splitStatements:false
INSERT INTO system_line(system_id, line_key)
SELECT DISTINCT system_id, 'legacy' FROM spec_change
ON CONFLICT (system_id, line_key) DO NOTHING;

UPDATE spec_change SET historical_target_state = 'UNCERTAIN' WHERE line_id IS NULL;

UPDATE spec_change sc
SET line_id = sl.id
FROM system_line sl
WHERE sl.system_id = sc.system_id AND sl.line_key = 'legacy'
  AND sc.line_id IS NULL;

ALTER TABLE spec_change ALTER COLUMN line_id SET NOT NULL;
ALTER TABLE spec_change DROP CONSTRAINT IF EXISTS spec_change_system_id_slug_key;
DO $$ BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'spec_change'::regclass AND conname = 'spec_change_line_id_slug_key'
    ) THEN
        ALTER TABLE spec_change ADD CONSTRAINT spec_change_line_id_slug_key UNIQUE(line_id, slug);
    END IF;
END $$;

INSERT INTO spec_change_target_evidence(spec_change_id, repo_id, source, source_id, ref_name, sha)
SELECT ss.spec_change_id, ss.repo_id, 'SNAPSHOT', ss.spec_change_id::text || ':' || ss.repo_id::text, NULL, ss.base_sha
FROM spec_change_snapshot ss
ON CONFLICT (spec_change_id, source, source_id, repo_id) DO NOTHING;

INSERT INTO spec_change_target_evidence(spec_change_id, repo_id, source, source_id, ref_name, sha)
SELECT w.spec_change_id, wr.repo_id, 'WORKSPACE', wr.workspace_id::text || ':' || wr.repo_id::text,
       CASE WHEN mr.target_branch LIKE 'refs/heads/%' THEN mr.target_branch ELSE 'refs/heads/' || mr.target_branch END,
       wr.baseline_sha
FROM agent_workspace w
JOIN agent_workspace_repository wr ON wr.workspace_id = w.id
JOIN merge_request mr ON mr.id = wr.merge_request_id AND mr.target_repo_id = wr.repo_id
ON CONFLICT (spec_change_id, source, source_id, repo_id) DO NOTHING;

INSERT INTO spec_change_target_evidence(spec_change_id, repo_id, source, source_id, ref_name, sha)
SELECT rc.spec_change_id, rc.repo_id, 'MERGE_REQUEST', mr.id::text,
       CASE WHEN mr.target_branch LIKE 'refs/heads/%' THEN mr.target_branch ELSE 'refs/heads/' || mr.target_branch END,
       mr.merge_commit_oid
FROM agent_task task
JOIN repository_change rc ON rc.id = task.repository_change_id
JOIN merge_request mr ON mr.id = task.merge_request_id AND mr.target_repo_id = rc.repo_id
WHERE rc.spec_change_id IS NOT NULL
ON CONFLICT (spec_change_id, source, source_id, repo_id) DO NOTHING;

INSERT INTO spec_change_target_evidence(spec_change_id, repo_id, source, source_id, ref_name, sha)
SELECT rc.spec_change_id, rc.repo_id, 'PROVENANCE', provenance.id::text,
       CASE WHEN mr.target_branch LIKE 'refs/heads/%' THEN mr.target_branch ELSE 'refs/heads/' || mr.target_branch END,
       provenance.commit_sha
FROM agent_provenance provenance
JOIN repository_change rc ON rc.id = provenance.repository_change_id
JOIN merge_request mr ON mr.id = provenance.merge_request_id AND mr.target_repo_id = rc.repo_id
WHERE rc.spec_change_id IS NOT NULL
ON CONFLICT (spec_change_id, source, source_id, repo_id) DO NOTHING;

--rollback DROP TABLE spec_change_target_decision;
--rollback DROP TABLE spec_change_target_evidence;
--rollback ALTER TABLE spec_change_snapshot DROP COLUMN binding_generation_id, DROP COLUMN target_ref;
--rollback ALTER TABLE spec_change DROP CONSTRAINT spec_change_line_id_slug_key;
--rollback ALTER TABLE spec_change ADD CONSTRAINT spec_change_system_id_slug_key UNIQUE(system_id, slug);
--rollback ALTER TABLE spec_change DROP COLUMN active_target_line_id;
--rollback ALTER TABLE spec_change DROP COLUMN historical_target_state;
--rollback ALTER TABLE spec_change DROP COLUMN line_id;
--rollback DROP INDEX system_line_binding_generation_lookup_idx;
--rollback DROP INDEX system_line_binding_generation_one_current_idx;
--rollback DROP TABLE system_line_binding_generation;
--rollback DROP TRIGGER spec_change_legacy_line_default_trigger ON spec_change;
--rollback DROP FUNCTION spec_change_legacy_line_default();
--rollback DROP TRIGGER agent_task_change_target_guard ON agent_task;
--rollback DROP FUNCTION block_unconfirmed_change_task_write();
--rollback DROP TRIGGER agent_run_change_target_guard ON agent_run;
--rollback DROP FUNCTION block_unconfirmed_change_run_write();
--rollback DROP TABLE system_line;
