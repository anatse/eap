--liquibase formatted sql

-- Phase 8, 8c-4 (`ARCHITECTURE.md` §4.14, `tasks/architecture-model-plan.md`
-- §2). Owned directly by `crates/architecture`, alongside `0047-arch-
-- model.sql`'s own tables and the same "domain-specific table, not routed
-- through `metadata`" convention.
--
-- `environment` is project-scoped (`org_id`, not `repo_id`) per the plan's
-- own schema sketch: a stand (`prod`/`stage`/`dev`, or whatever a real
-- deployment names its own) belongs to the project, not to whichever one
-- repository happens to declare `architecture.yaml` -- matching how
-- `arch_source.org_id` is already the project-level id `8a-5` denormalized
-- for exactly this kind of project-scoped concern.
--
-- `deployment_unit` is one row per `(element, environment)` pair --
-- `2-E1`'s own DoD, "one element on two stands, two independent rows".
-- `inventory_ref`/`config_digest` are provenance only (plan §2: "references,
-- doesn't parse") -- the file's own raw content is never stored anywhere,
-- per §10.1/`S-3`; only these two fields plus the already-normalized
-- `address`/`deployed_version` ever reach a row here. `version_source`
-- distinguishes the two ways `deployed_version` was learned (plan §8.4:
-- inventory first, a CD report can override it later) -- CD reporting
-- itself isn't built until whichever later task actually wires it in;
-- the column exists now so `8c-5`'s own inventory-only writer already
-- writes the correct value (`'inventory'`) rather than a placeholder that
-- would need a data migration once CD reporting lands.

--changeset ai-author:0048-environment
CREATE TABLE environment (
    id UUID PRIMARY KEY,
    org_id UUID NOT NULL,
    name TEXT NOT NULL,
    UNIQUE (org_id, name)
);

--rollback DROP TABLE environment;

--changeset ai-author:0048-deployment-unit
CREATE TABLE deployment_unit (
    id UUID PRIMARY KEY,
    element_id UUID NOT NULL REFERENCES arch_element(id) ON DELETE CASCADE,
    environment_id UUID NOT NULL REFERENCES environment(id) ON DELETE CASCADE,
    inventory_ref TEXT NOT NULL,
    config_digest TEXT NOT NULL,
    address TEXT,
    deployed_version TEXT,
    version_source TEXT,
    UNIQUE (element_id, environment_id)
);

CREATE INDEX deployment_unit_environment_id_idx ON deployment_unit (environment_id);

--rollback DROP TABLE deployment_unit;
