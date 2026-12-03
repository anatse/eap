--liquibase formatted sql

-- Попытки синхронизации хранят краткую диагностику; старые строки
-- удаляются фоновым retention-процессом после 90 дней.
--changeset ai-author:0233-mirror-sync-history
CREATE TABLE mirror_sync_attempt (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    mirror_id UUID NOT NULL REFERENCES mirror_config(id) ON DELETE CASCADE,
    direction TEXT NOT NULL CHECK (direction IN ('pull', 'push', 'both')),
    status TEXT NOT NULL CHECK (status IN ('running', 'success', 'partial', 'error')),
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ NULL,
    updated_refs JSONB NOT NULL DEFAULT '[]'::jsonb,
    rejected_refs JSONB NOT NULL DEFAULT '[]'::jsonb,
    error TEXT NULL,
    duration_ms BIGINT NULL
);
CREATE INDEX mirror_sync_attempt_mirror_started_idx ON mirror_sync_attempt (mirror_id, started_at DESC);
CREATE INDEX mirror_sync_attempt_retention_idx ON mirror_sync_attempt (finished_at) WHERE finished_at IS NOT NULL;

--rollback DROP TABLE mirror_sync_attempt;
