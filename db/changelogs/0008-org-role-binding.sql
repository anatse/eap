--liquibase formatted sql

-- Phase 1 (P1-5, `P1-T3b`): `ORG_ROLE_BINDING` — the policy store behind
-- the casbin Authorization Engine (`ARCHITECTURE.md` §4.4 ERD, §4.4a,
-- §3.3's "Policy Store — Postgres-backed casbin adapter").
--
-- A binding grants (or denies) a **role at a node** in the org tree. It
-- applies to that node and, by inheritance, to everything below it; the
-- **most specific** applicable binding wins (§4.4a). Specificity is
-- literally `nlevel(organization.path)` — the deeper the node, the more
-- specific the binding — which is why this table has no priority column of
-- its own: the tree already ranks its own nodes, and a second, manually
-- maintained ranking could disagree with it.
--
-- Why a real table with a real FK instead of the generic
-- `casbin_rule(ptype, v0..v5)` shape the off-the-shelf `sqlx-adapter`
-- crate creates: `ORG_ROLE_BINDING` is a first-class entity in §4.4's ERD
-- (it is joined, listed, audited, and cascade-deleted with its org), and
-- the ordering that makes most-specific-wins work is a join against
-- `organization.path` — neither is expressible over five opaque `vN`
-- columns. See `tasks/phase-1-context.md`'s P1-5 entry for the full
-- comparison (including the sqlx 0.8-vs-0.9 version conflict).
--
-- `subject` is the platform's stable identity anchor: Keycloak's `sub`
-- claim, which is also what a PAT resolves to (`auth::Claims::subject`,
-- P1-2 decision 4 / P1-3). Deliberately TEXT, not an FK to a `user` table
-- — no such table exists yet (users live in Keycloak; §3.1 keeps identity
-- federation out of platform code), and inventing one here would be a
-- second source of truth for identity.

--changeset ai-author:0008-org-role-binding-table
CREATE TABLE org_role_binding (
    id UUID PRIMARY KEY,
    org_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    -- The role ladder (§4.4a names `Owner`, `Maintainer`, `Developer`, ...).
    -- Each role's action set is defined in `metadata::role_binding::Role`;
    -- constrained here too because nothing stops a second, non-Rust writer.
    role TEXT NOT NULL CHECK (role IN ('owner', 'maintainer', 'developer', 'reader')),
    -- `allow` grants the role's actions at this node and below; `deny`
    -- refuses them. A `deny` exists so a more specific node can override an
    -- inherited grant (§4.4a's "a binding at a subgroup overrides one
    -- inherited from a parent group") without deleting the ancestor's.
    effect TEXT NOT NULL CHECK (effect IN ('allow', 'deny')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- One verdict per (node, subject, role): a subject cannot be both
    -- granted and denied the *same* role at the *same* node, which is the
    -- only genuinely contradictory case. Different roles at one node are
    -- allowed and resolved deterministically (deny first — see
    -- `list_policy_lines`'s ORDER BY).
    CONSTRAINT org_role_binding_node_subject_role_key UNIQUE (org_id, subject, role)
);

-- The two access paths: "all bindings for this subject" (not yet used, but
-- the shape an admin UI and the P1-13 audit trail both need) and the policy
-- load, which scans by org.
CREATE INDEX org_role_binding_org_idx ON org_role_binding (org_id);
CREATE INDEX org_role_binding_subject_idx ON org_role_binding (subject);

--rollback DROP INDEX org_role_binding_subject_idx;
--rollback DROP INDEX org_role_binding_org_idx;
--rollback DROP TABLE org_role_binding;
