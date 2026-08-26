--liquibase formatted sql

-- Org-level branch-protection defaults, inherited down the org tree with
-- repo-level override (backlog item 6, tasks/impr_and_errors.md's own
-- "Наброски" list: "настройка модерации... на нескольких уровнях, с
-- возможностью наследования или переопределения"). Prior review of this
-- backlog item (tasks/impr-and-errors-verification-2026-08-25.md,
-- "Поправка 1") found the missing piece was narrower than the item's own
-- wording suggests: `branch_protection` (repo-level rules, required
-- approvals, human-only approvals, allowed_pushers) already exists and is
-- already enforced end to end -- the one real gap is an organization-level
-- *default* that a repository under that org inherits unless it declares
-- its own rule for the same pattern.
--
-- Same column shape as `branch_protection` (`0010`, extended by `0045`/
-- NF-41's `required_human_approvals`/`allowed_pushers`), `org_id` instead
-- of `repo_id`. Resolution (nearest-ancestor-wins, exact-pattern
-- repo-level override) lives in `crates/metadata::branch_protection::
-- PostgresBranchProtectionRepository::list_effective_rules` -- the same
-- `nlevel(o.path) DESC` "most-specific-first" idiom
-- `MetadataRepository::list_permissions` already established for
-- `org_role_binding` inheritance (§4.4a), reused rather than reinvented.
--
-- `UNIQUE (org_id, pattern)` mirrors `branch_protection`'s own constraint
-- -- one default per pattern per org node.

--changeset ai-author:0059-org-branch-protection-default
CREATE TABLE org_branch_protection_default (
    id UUID NOT NULL DEFAULT gen_random_uuid(),
    org_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    pattern TEXT NOT NULL,
    block_direct_push BOOLEAN NOT NULL DEFAULT false,
    block_force_push BOOLEAN NOT NULL DEFAULT true,
    required_approvals INT NOT NULL DEFAULT 0,
    required_human_approvals INT NOT NULL DEFAULT 0,
    allowed_pushers TEXT[] NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, id),
    UNIQUE (org_id, pattern)
);

--rollback DROP TABLE org_branch_protection_default;
