--liquibase formatted sql

-- "Наброски" idea #1 (`tasks/impr_and_errors.md`): a "Project" grouping
-- level between an organization's own department hierarchy and its
-- repositories -- deliberately *not* a new entity/table. `organization`
-- already supports arbitrary-depth hierarchy (P1-4), a repository already
-- attaches to exactly one org node via `repository.org_id`, and "team"
-- already has a real, working shape (`org_role_binding.subject = 'team:
-- <keycloak_group_id>'`, resolved live from Keycloak at policy-load time,
-- NF-26) -- a Project is simply an ordinary org node that opts into two
-- extra, purely descriptive fields:
--
-- `is_project`: a UI/navigation marker distinguishing "this node
-- represents a real project" from a plain department/grouping node nearer
-- the tree's root -- never consulted by authorization (role bindings
-- already work identically on every org node regardless of this flag).
-- Defaults `false`, so every existing org node is unaffected until an
-- admin explicitly opts one in.
--
-- `architecture_doc`: the "project architecture" artifact the original
-- sketch named -- free-text/markdown describing the project and the
-- relationships between its repos/services, for both AI and human
-- readers. Nullable: most nodes, including most projects initially, won't
-- have one yet.

--changeset ai-author:0044-organization-project-fields
ALTER TABLE organization ADD COLUMN is_project BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE organization ADD COLUMN architecture_doc TEXT;

--rollback ALTER TABLE organization DROP COLUMN architecture_doc;
--rollback ALTER TABLE organization DROP COLUMN is_project;
