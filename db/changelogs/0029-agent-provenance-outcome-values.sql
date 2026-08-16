--liquibase formatted sql

-- Phase 7 follow-up (found live, 2026-08-16): `0025-agent-provenance.sql`'s
-- own `outcome` CHECK constraint only ever anticipated an MR's own
-- lifecycle ('merged', 'closed', 'reverted') -- the values a future
-- update to `apps/server::merge_requests`'s merge/close handlers would
-- write for `propose_file_change`/`open_merge_request`. It never
-- anticipated `validate_proposed_change` (7F), which -- unlike those two
-- -- already knows its own real outcome synchronously and started
-- writing it immediately (`crates/agentgw::record_provenance`'s own
-- doc). The original three-value CHECK silently rejected every one of
-- `run_validation_job`'s own real outcome strings ('completed', 'timed
-- out', 'job failed') -- found via a real `list_agent_activity` call
-- coming back empty after a genuinely successful validation run, not
-- assumed. Widened here rather than dropped entirely, so a typo'd
-- future outcome string still fails loudly at the database layer
-- instead of silently succeeding as free text.

--changeset ai-author:0029-agent-provenance-outcome-values
ALTER TABLE agent_provenance DROP CONSTRAINT agent_provenance_outcome_check;
ALTER TABLE agent_provenance ADD CONSTRAINT agent_provenance_outcome_check
    CHECK (outcome IN ('merged', 'closed', 'reverted', 'completed', 'timed out', 'job failed') OR outcome LIKE 'error: %');

--rollback ALTER TABLE agent_provenance DROP CONSTRAINT agent_provenance_outcome_check;
--rollback ALTER TABLE agent_provenance ADD CONSTRAINT agent_provenance_outcome_check CHECK (outcome IN ('merged', 'closed', 'reverted'));
