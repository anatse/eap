--liquibase formatted sql

-- P1-7: branch protection rules, enforced in the receive-pack path via the
-- pre-receive hook (ARCHITECTURE.md §3.3, §4.4a -- "repository/branch
-- policy answers 'what can they do to this ref'"). A rule matches a branch
-- name pattern within one repository and blocks (a) any direct push and/or
-- (b) any non-fast-forward push (force-push or deletion) to a matching ref,
-- unless the pusher holds `admin` on the repository -- the documented
-- override. See apps/server/src/branch_protection.rs for the matcher and
-- apps/server/src/hooks.rs's branch_protection_check for the rejection
-- matrix itself.
--
-- (repo_id, id) as PK puts repo_id in the leading position, per §4.12's
-- shard-key rule (the same lesson Finding 5 fixed on `outbox`) -- this is
-- consulted on every push to a repo with any protection rules at all. `id`
-- keeps its own surrogate value (not just `pattern`) so the REST API has a
-- stable, URL-safe identifier to delete by; patterns can contain `/` and
-- `*`, which are awkward as a path segment. UNIQUE(repo_id, pattern) is the
-- actual business key -- two rules for the same pattern on the same repo
-- would just be ambiguous, not meaningfully different.
--
-- `pattern` matching is intentionally not full glob: exact match, or a
-- trailing `*` as a prefix match (`release/*`). See the matcher's own doc
-- for why a bigger glob dependency wasn't worth it for this.

--changeset ai-author:0010-branch-protection
CREATE TABLE branch_protection (
    id UUID NOT NULL DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL,
    pattern TEXT NOT NULL,
    block_direct_push BOOLEAN NOT NULL DEFAULT false,
    block_force_push BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, id),
    UNIQUE (repo_id, pattern)
);

--rollback DROP TABLE branch_protection;
