--liquibase formatted sql

-- Phase 1 (P1-13, `P1-T8b`): the audit trail `ARCHITECTURE.md` §4.2's
-- poison-message paragraph already assumed exists ("halts the search
-- indexer, the commit indexer, and audit indefinitely"). `audit_event`
-- deliberately stores the topic name as `event_type` and the raw JSON
-- payload as-is (`JSONB`), not a per-event-type typed table — an audit
-- log's job is "what happened, when, verbatim," not answering typed
-- queries about one specific event's fields; a typed table per event
-- would also need a schema migration every time a new domain event
-- shipped, exactly the coupling this design avoids. `apps/server::audit`
-- owns this table directly (same convention P1-11 settled for `secrets`
-- owning `secret`: a domain-specific table, not routed through
-- `metadata`).
--
-- No `repo_id`/`org_id` leading column (unlike `outbox`/`ref`/`job_lease`,
-- §4.12's shard-key convention) — deliberate, not an oversight: an audit
-- event's payload may or may not even reference a repo (`PolicyChanged`
-- doesn't), so there is no single shard key every row shares, and the
-- read pattern (paginate by time, optionally filter by type) doesn't hot
-- -path through a per-repo write lease the way `ref`/`job_lease` do.

--changeset ai-author:0013-audit-event-table
CREATE TABLE audit_event (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    event_type TEXT NOT NULL,
    payload JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The query API's actual access pattern: paginate newest-first, optionally
-- filtered by event_type.
CREATE INDEX audit_event_occurred_at_idx ON audit_event (occurred_at DESC);
CREATE INDEX audit_event_type_occurred_at_idx ON audit_event (event_type, occurred_at DESC);

--rollback DROP INDEX audit_event_type_occurred_at_idx;
--rollback DROP INDEX audit_event_occurred_at_idx;
--rollback DROP TABLE audit_event;
