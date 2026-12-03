--liquibase formatted sql

-- NF-4 (`tasks/new_features_plan.md`): fields `ARCHITECTURE.md` §4.13's
-- Provenance & Outcome Ledger already named -- "author_kind = human |
-- agent, model_id, session_id, prompt_hash" -- but `agent_provenance`
-- (0025) never carried the latter three, and `decision_record` (0027)
-- had no author_kind at all despite `record_decision` already knowing
-- the real `auth::pat::TokenKind` at write time and discarding it. Both
-- are the identical concern (agent-authorship metadata), owned by the
-- same crate (`crates/agentgw` writes both), so one changeset covers
-- both tables rather than splitting an idea across two migrations.
--
-- Genuinely, not backfillably, unrecoverable for rows written before
-- this migration: nothing about which model, MCP session, or prompt
-- drove a past action was ever recorded, so those facts are gone for
-- every row that predates this column existing -- exactly the
-- irreversible-cost argument `tasks/new_features.md` §3.3 makes for why
-- this class of field can't wait.

--changeset ai-author:0032-agent-provenance-model-session-prompt
-- All three nullable: unlike `commit_embedding.model_id` (always
-- truthfully backfillable to the one model that ever wrote a row),
-- there is no honest default here -- a pre-migration row simply never
-- recorded these facts. `model_id` is the calling agent's own LLM
-- (caller-supplied, since this server has no way to know which model is
-- driving an MCP client); `session_id` is read server-side from the
-- real MCP `Mcp-Session-Id` transport header, never caller-asserted;
-- `prompt_hash` is caller-supplied and left NULL when a caller doesn't
-- send one, named honestly rather than fabricated.
ALTER TABLE agent_provenance ADD COLUMN model_id TEXT;
ALTER TABLE agent_provenance ADD COLUMN session_id TEXT;
ALTER TABLE agent_provenance ADD COLUMN prompt_hash TEXT;

--rollback ALTER TABLE agent_provenance DROP COLUMN prompt_hash;
--rollback ALTER TABLE agent_provenance DROP COLUMN session_id;
--rollback ALTER TABLE agent_provenance DROP COLUMN model_id;

--changeset ai-author:0032-decision-record-author-kind-confidence
-- `author_kind` defaults `'human'` and is truthfully backfillable in the
-- same sense `commit_embedding.model_id` is -- every decision_record row
-- written before this column existed was in fact written by a human
-- caller (`record_decision`'s own author_kind derivation didn't exist
-- yet, so no agent-authored row could have been silently mis-marked).
-- `confidence` is genuinely unrecoverable for old rows -- left NULL,
-- never defaulted to a number nobody actually reported.
ALTER TABLE decision_record ADD COLUMN author_kind TEXT NOT NULL DEFAULT 'human' CHECK (author_kind IN ('human', 'agent'));
ALTER TABLE decision_record ADD COLUMN confidence REAL CHECK (confidence IS NULL OR confidence BETWEEN 0 AND 1);

--rollback ALTER TABLE decision_record DROP COLUMN confidence;
--rollback ALTER TABLE decision_record DROP COLUMN author_kind;
