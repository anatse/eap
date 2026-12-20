--liquibase formatted sql

-- SDC 4.1: retain acceptance/conformance results for the exact change and
-- target binding. The legacy Check Run key intentionally remains unchanged.
--changeset ai-author:0276-sdc-line-check-projection splitStatements:false
CREATE TABLE repository_change_check_projection (
    repository_change_id UUID NOT NULL REFERENCES repository_change(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    line_id UUID NOT NULL REFERENCES system_line(id) ON DELETE CASCADE,
    target_ref TEXT NOT NULL CHECK (target_ref ~ '^refs/heads/.+'),
    binding_generation_id UUID NOT NULL REFERENCES system_line_binding_generation(id),
    sha TEXT NOT NULL,
    context TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'in_progress', 'completed')),
    conclusion TEXT CHECK (conclusion IS NULL OR conclusion IN ('success', 'failure', 'neutral', 'cancelled', 'timed_out', 'action_required', 'stale')),
    details JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repository_change_id, target_ref, binding_generation_id, sha, context)
);
CREATE INDEX repository_change_check_projection_lookup_idx
    ON repository_change_check_projection(repo_id, sha, context);
CREATE INDEX repository_change_check_projection_line_idx
    ON repository_change_check_projection(line_id, target_ref, sha);
--rollback DROP TABLE repository_change_check_projection;
