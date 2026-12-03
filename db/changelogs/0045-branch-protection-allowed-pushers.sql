--liquibase formatted sql

-- "Наброски" idea #7 (`tasks/impr_and_errors.md`): branch protection
-- itself (required approvals/checks, block direct/force push) already
-- shipped complete in P1-7/P2-5/P2-8/P2-9. The one real gap found while
-- re-reading that work against the idea: GitHub/Bitbucket-style "restrict
-- who can push to this branch" -- today `block_direct_push` is only a
-- boolean (nobody but an `admin`-holder may push at all), with no way to
-- name specific people/teams as an exception below full admin.
--
-- `allowed_pushers`: a list of subjects using the exact same grammar
-- `org_role_binding.subject` already established -- either a bare
-- identity subject, or `team:<keycloak_group_id>` (NF-26, resolved live
-- against Keycloak at enforcement time, not stored as a frozen member
-- list). Empty (the default, `'{}'`) means "no restriction beyond the
-- existing block_direct_push/block_force_push flags" -- unchanged
-- behavior for every rule created before this column existed. A plain
-- `TEXT[]`, matching the `personal_access_token.scope_tool_allowlist`
-- precedent (`0038-pat-agent-scope.sql`) for "a small admin-entered list
-- of strings" -- branch-protection rules are already documented as "not
-- editable in place, delete and re-create," so no join table is needed
-- for update ergonomics either.

--changeset ai-author:0045-branch-protection-allowed-pushers
ALTER TABLE branch_protection ADD COLUMN allowed_pushers TEXT[] NOT NULL DEFAULT '{}';

--rollback ALTER TABLE branch_protection DROP COLUMN allowed_pushers;
