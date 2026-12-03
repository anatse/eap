--liquibase formatted sql

-- Phase 8, 8e-7 (`tasks/architecture-model-8e-correction.md` §3.1/§5.1).
-- Replaces the old "one stand = one file, in this repo" assumption
-- `environment.last_import_error` (`0049`) and `deployment_unit.
-- inventory_ref`/`config_digest` (`0048`) carried implicitly: a real
-- stand is a *stack* of config sources, ordered by precedence, possibly
-- across several repos and dialects (`8e-2`'s own `environments[].
-- sources[]`). One row here is one declared source, after `8e-8`'s
-- import resolves its wire-form `repo`/`ref` (defaulting to "this repo,
-- this commit") into concrete values.
--
-- `source_ref`/`content_digest` absorb `deployment_unit`'s own
-- `inventory_ref`/`config_digest` columns, moved here because they are
-- now a fact about the *source*, not about every element it happens to
-- mention -- the old columns duplicated the identical value onto every
-- `deployment_unit` row imported from the same file.
--
-- `declaring_repo_id` is *not* in the correction doc's own literal
-- column sketch -- a real gap found while writing this migration.
-- `deployment_unit`/`deployment_reference`'s own "replace, scoped to
-- this repo's own rows" idempotency (`0048`/`0050`) works by scoping
-- through `element_id`'s FK to `arch_element.repo_id`; `environment_
-- source` has no element to chain through (a source isn't an
-- element-owned fact), so replacing it safely -- without one repo's
-- re-import wiping another repo's independently-declared sources for
-- the same-named environment -- needs its own explicit scoping column.
-- `repo_id` itself can't serve double duty for this: it's the source's
-- own *target* repo (nullable, resolved from the wire form's optional
-- `repo:`), which is a different fact from *which architecture.yaml
-- declared this row in the first place*.

--changeset ai-author:0053-environment-source
CREATE TABLE environment_source (
    id UUID PRIMARY KEY,
    environment_id UUID NOT NULL REFERENCES environment(id) ON DELETE CASCADE,
    declaring_repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    repo_id UUID REFERENCES repository(id) ON DELETE CASCADE,
    git_ref TEXT,
    path TEXT NOT NULL,
    overlay TEXT,
    dialect TEXT NOT NULL,
    layer_index INT NOT NULL,
    source_ref TEXT NOT NULL,
    content_digest TEXT NOT NULL,
    last_import_error TEXT
);

CREATE INDEX environment_source_environment_id_idx ON environment_source (environment_id);
CREATE INDEX environment_source_declaring_repo_id_idx ON environment_source (declaring_repo_id);

--rollback DROP TABLE environment_source;
