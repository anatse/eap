--liquibase formatted sql

-- Phase 9, task 9a-6 (`tasks/phase-9-context.md` decisions D4/D5):
-- `spec_requirement_id_allocation` is the platform's own reservation
-- counter for requirement ids, one row per `(system_id, prefix)`. It is
-- deliberately *not* `SELECT MAX(...)` over `spec_requirement`: that
-- table only holds ids that have already been *pushed*, so two agents
-- each drafting a change concurrently would both read the same MAX and
-- both pick the same next id, and neither would be wrong at read time --
-- by the time either push lands, it is too late. The counter exists so a
-- reservation can happen *before* the file that will carry the id does.
--
-- `system_id` references `organization(id)`, the same "a System is an
-- org node with kind = 'SYSTEM'" convention `system_repository` (`0064`)
-- already uses -- not a new `system` table.
--
-- Every allocation is a single statement:
--
--   INSERT INTO spec_requirement_id_allocation (system_id, prefix, next_number)
--   VALUES ($1, $2, $3)
--   ON CONFLICT (system_id, prefix) DO UPDATE
--     SET next_number = spec_requirement_id_allocation.next_number + $4
--   RETURNING next_number
--
-- which is what makes two concurrent allocations for the same
-- `(system_id, prefix)` safe with no advisory lock and no SELECT-then-
-- UPDATE round trip: Postgres serializes concurrent `INSERT ... ON
-- CONFLICT` statements targeting the same key through the unique index
-- itself (`PRIMARY KEY (system_id, prefix)` below *is* that index), so
-- whichever caller's `INSERT` loses the race is guaranteed to see the
-- winner's already-committed `next_number` in its own `DO UPDATE`, never
-- a stale value it read itself. `crates/spec::SpecStore::
-- allocate_requirement_ids` is the only writer.
--
-- **An allocated id is a reservation, not a fact.** An agent that
-- allocates ids for a drafted change may abandon that draft, so a gap in
-- the sequence (an id that was allocated but never written into any
-- file) is expected and is not an error. Allocated ids are never
-- reclaimed or compacted: D4 makes a requirement id immutable once it
-- exists in a file, and reusing a number that was ever handed out would
-- silently re-point history onto a different requirement.
--
-- Seeding this counter's first row for a `(system_id, prefix)` pair
-- correctly matters more than it looks: this System's spec repository
-- may already carry hand-written ids that were never allocated through
-- this table at all (every id imported before 9a-6 shipped, or written
-- directly by a human). The first allocation for a prefix must start
-- above the highest such id already present in the projection, or it
-- collides with real, already-published identity on its very first
-- call -- a D5 violation. `allocate_requirement_ids` computes that seed
-- (`MAX` over `spec_requirement` joined to `spec_source` by `system_id`,
-- matching `requirement_key ~ 'REQ-<prefix>-[0-9]+'`, defaulting to 1
-- absent any match) and performs the seeding read plus the first
-- `INSERT` in one transaction.

--changeset ai-author:0066-spec-requirement-id-allocation
CREATE TABLE spec_requirement_id_allocation (
    system_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    prefix TEXT NOT NULL,
    next_number BIGINT NOT NULL,
    PRIMARY KEY (system_id, prefix)
);

--rollback DROP TABLE spec_requirement_id_allocation;
