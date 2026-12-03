--liquibase formatted sql

-- Phase 7 (7E, `ARCHITECTURE.md` §4.13's "Provenance & Outcome Ledger" —
-- "immutable author-kind/model/session provenance + change outcomes").
-- First real caller: `crates/agentgw`'s two write-capable tools
-- (`propose_file_change`, `open_merge_request`) each record one row here
-- on success -- the platform's first real agent-authored actions, and
-- the first real thing this ledger has to say anything about.
--
-- `outcome`/`outcome_at` are nullable and unwritten by anything yet --
-- named here as real, deliberately deferred scope (matching this
-- phase's own entry-check survey), not silently assumed done: wiring a
-- real outcome update into `apps/server::merge_requests`'s merge/close
-- handlers is a separate, later task, not bundled into the write path
-- this changeset actually needs today.
--
-- Owned directly by `apps/server::agent_provenance` (once that module
-- exists) the same way `webhook_config`/`personal_access_token` are
-- owned by their own modules, not routed through `metadata` -- a
-- domain-specific table for a domain-specific concern.

--changeset ai-author:0025-agent-provenance-table
CREATE TABLE agent_provenance (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    -- The PAT subject that authenticated the MCP call -- the same
    -- `Claims::subject` every other actor-attribution column in this
    -- schema already uses (`webhook_delivery`, `audit_event`'s payloads).
    subject TEXT NOT NULL,
    -- 'human' or 'agent' -- `auth::pat::TokenKind` at the time of the
    -- call, denormalized here rather than joined from
    -- `personal_access_token` at read time: a token can be revoked or
    -- reissued later, but what it *was* when this action happened is
    -- the provenance fact worth keeping immutable.
    token_kind TEXT NOT NULL CHECK (token_kind IN ('human', 'agent')),
    -- The MCP tool name, verbatim ('propose_file_change',
    -- 'open_merge_request', ...) -- not an enum, so a new tool needs no
    -- migration to start showing up here.
    action TEXT NOT NULL,
    -- The action's own real result: a branch name (propose_file_change)
    -- or a merge_request id as text (open_merge_request). Not typed
    -- further -- what "the resource" even is varies by action, the same
    -- "verbatim, not over-modeled" call `audit_event.payload` already
    -- made for an analogous reason.
    resource_ref TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Deliberately unwritten today -- see this changeset's own header.
    outcome TEXT CHECK (outcome IN ('merged', 'closed', 'reverted')),
    outcome_at TIMESTAMPTZ
);

-- The real read pattern this table's own first (and so far only) reader,
-- `list_agent_activity`, actually needs: one repo, newest first.
CREATE INDEX agent_provenance_repo_id_created_at_idx ON agent_provenance (repo_id, created_at DESC);

--rollback DROP INDEX agent_provenance_repo_id_created_at_idx;
--rollback DROP TABLE agent_provenance;
