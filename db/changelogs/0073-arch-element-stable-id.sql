--liquibase formatted sql

-- Phase 8h / Phase 9g prerequisite. `arch_element.id` remains the internal
-- row identity; `stable_id` is the author-controlled identity from
-- architecture.yaml used for cross-domain links. It is nullable so existing
-- name-only models continue to import and can be migrated incrementally.

--changeset ai-author:0073-arch-element-stable-id
ALTER TABLE arch_element ADD COLUMN stable_id TEXT;

CREATE UNIQUE INDEX arch_element_repo_stable_id_uq
    ON arch_element (repo_id, stable_id)
    WHERE stable_id IS NOT NULL;

--rollback DROP INDEX arch_element_repo_stable_id_uq;
--rollback ALTER TABLE arch_element DROP COLUMN stable_id;
