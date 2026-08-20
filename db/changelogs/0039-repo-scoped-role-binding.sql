--liquibase formatted sql

-- NF-25 (`tasks/new_features_plan.md`): per-repo role bindings, riding the
-- *existing* org-tree mechanism rather than adding a new authorization
-- dimension. `crates/auth::authz`'s casbin model (`r = sub, org, act`) has
-- no resource dimension at all -- adding a 4th (`r = sub, org, repo, act`)
-- would break the memo key, `invalidate`'s scoped purge, and all 34
-- `.enforce(` call sites, none of which this task's own DoD asks to touch.
--
-- Instead: a repo-scoped binding is stored as an ordinary `org_role_binding`
-- row whose `org_id` points at a **synthetic child node** of the repo's real
-- org -- `organization.repo_id`, set exactly once per repository the first
-- time it gets a repo-scoped binding (`OrganizationRepository::
-- get_or_create_repo_node`), never for an ordinary org. Its `path` is
-- computed by the *existing* `organization_set_path`/`organization_
-- cascade_path` triggers (0007) exactly like any other child org -- moving
-- the real org above it re-parents and re-paths the synthetic node for
-- free, which is the whole point of this design over a hand-rolled 4th
-- dimension: `org_scope_match`'s ancestor-prefix test, the memo key, and
-- `invalidate`'s scoped purge all keep working unmodified, because a
-- repo-scoped grant is, structurally, just a deeper org-tree node.
--
-- `organization` never needed a "kind" column to make this work: `repo_id
-- IS NOT NULL` *is* the marker, and every existing org-listing query
-- (`list_root_organizations`/`list_all_organizations`) already only
-- selects the columns it always has -- callers that must never surface a
-- synthetic node filter on `repo_id IS NULL` explicitly (`crates/metadata`
-- side, not enforced here) rather than this migration inventing a second,
-- redundant boolean.

--changeset ai-author:0039-organization-repo-id
ALTER TABLE organization ADD COLUMN repo_id UUID NULL REFERENCES repository(id) ON DELETE CASCADE;

-- One synthetic node per repository. The partial index (not a plain
-- `UNIQUE(repo_id)`) is what lets every ordinary org keep `repo_id NULL`
-- without Postgres treating all those NULLs as a uniqueness violation --
-- same reasoning `organization_root_slug_key` (0007) already established
-- for `parent_id IS NULL`.
CREATE UNIQUE INDEX organization_repo_id_key ON organization (repo_id) WHERE repo_id IS NOT NULL;

-- Defense-in-depth, not the only thing enforcing it: the one write path
-- (`get_or_create_repo_node`) always passes a real `parent_org_id`, so a
-- repo-node is never actually created rootless -- but a constraint here
-- means a future direct-SQL or buggy caller fails loudly at the database
-- rather than silently producing a repo-scoped binding that resolves to
-- nothing (a root synthetic node's own `path` would have no org ancestor
-- for `org_scope_match` to inherit from, quietly acting exactly like an
-- org-less repo again).
ALTER TABLE organization ADD CONSTRAINT organization_repo_node_has_parent CHECK (repo_id IS NULL OR parent_id IS NOT NULL);

--rollback ALTER TABLE organization DROP CONSTRAINT organization_repo_node_has_parent;
--rollback DROP INDEX organization_repo_id_key;
--rollback ALTER TABLE organization DROP COLUMN repo_id;
