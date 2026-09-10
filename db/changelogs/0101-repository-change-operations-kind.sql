--liquibase formatted sql

-- `agent-writes-carry-their-trace` task 2.1 (REQ-AGENT-SDD-036). Ad-hoc
-- agent work that changes no behaviour contract -- test fixes, infra,
-- tooling, refactors -- attaches to a standing per-repository "operations"
-- entity instead of its own `openspec/changes/<slug>/` directory.
--
-- That entity is a `repository_change` row with `kind = 'operations'` and
-- no `spec_change_id`. Every System-scoped read path reaches
-- `repository_change` through `JOIN spec_change ON sc.id = rc.spec_change_id`
-- keyed by `(system_id, slug)`, so a `spec_change_id IS NULL` row is
-- invisible to `list_repository_changes` / `list_spec_changes` /
-- `reconcile_repository_change` / `lifecycle_blockers` for free -- no
-- `WHERE kind <> 'operations'` filters to add or forget. The
-- `status = 'IN_PROGRESS'` CHECK below makes "COMPLETED/VERIFIED/MERGED"
-- unrepresentable, so no future code path can report it archivable.

--changeset ai-author:0101-repository-change-operations-kind
ALTER TABLE repository_change
    ALTER COLUMN spec_change_id DROP NOT NULL,
    ADD COLUMN kind TEXT NOT NULL DEFAULT 'spec' CHECK (kind IN ('spec', 'operations')),
    ADD CONSTRAINT repository_change_kind_spec_chk
        CHECK ((kind = 'spec') = (spec_change_id IS NOT NULL)),
    ADD CONSTRAINT repository_change_operations_status_chk
        CHECK (kind <> 'operations' OR status = 'IN_PROGRESS');

-- One operations row per repository. `UNIQUE (spec_change_id, repo_id)`
-- (0068) does not constrain rows whose `spec_change_id` is NULL.
CREATE UNIQUE INDEX repository_change_operations_uq
    ON repository_change (repo_id) WHERE kind = 'operations';

-- An operations task carries `repository_change_id` but no
-- `spec_change_task_id`; the old biconditional forbade that. The
-- `validate_artifact_trace` kind branch enforces the other direction (a
-- spec-kind task MUST have `spec_change_task_id`).
ALTER TABLE agent_task DROP CONSTRAINT agent_task_spec_links_pair_chk;
ALTER TABLE agent_task ADD CONSTRAINT agent_task_spec_links_pair_chk
    CHECK (spec_change_task_id IS NULL OR repository_change_id IS NOT NULL);

--rollback ALTER TABLE agent_task DROP CONSTRAINT agent_task_spec_links_pair_chk;
--rollback ALTER TABLE agent_task ADD CONSTRAINT agent_task_spec_links_pair_chk CHECK ((spec_change_task_id IS NULL) = (repository_change_id IS NULL));
--rollback DROP INDEX repository_change_operations_uq;
--rollback ALTER TABLE repository_change DROP CONSTRAINT repository_change_operations_status_chk, DROP CONSTRAINT repository_change_kind_spec_chk, DROP COLUMN kind, ALTER COLUMN spec_change_id SET NOT NULL;
