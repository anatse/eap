--liquibase formatted sql

-- Phase 9, task 9a-4 (`tasks/phase-9-context.md` decisions D2/D4/D5/D14):
-- the Postgres projection of `openspec/specs/<capability>/spec.md`, parsed
-- by the I/O-free `crates/spec` (task 9a-3). Git is the source of truth;
-- these tables are a read model that a push rebuilds, never something
-- edited directly. Same `source_sha` / `last_good_sha` / `parse_error`
-- triple `arch_source` established in `0047-arch-model.sql`, deliberately
-- reused rather than reinvented -- a broken push must record the error and
-- leave the previous good projection completely intact, and that
-- three-state shape is what makes "declared but currently broken"
-- distinguishable from both "never declared" (no row) and "healthy".
--
-- `spec_source.repo_id` is the primary key, not `(repo_id, source_sha)`:
-- there is exactly one current projection per repo, the same "reimport by
-- fact, not by monotonicity" rule `arch_source` already lives by (see that
-- table's own module doc in `crates/architecture/src/store.rs`). `scope`
-- distinguishes the two ways a repository can carry specs (D14): a
-- System's dedicated spec repository (`system_repository.role = 'SPEC'`,
-- `0064`), where `system_id` names which System, versus a single ordinary
-- repository carrying its own `openspec/` directory for its own use,
-- where `system_id` is NULL. Application logic (not a trigger, matching
-- `system_repository`'s own precedent) decides which case a given push is.
--
-- `spec_capability`/`spec_requirement`/`spec_scenario` mirror the parser's
-- own `Capability`/`Requirement`/`Scenario` shape one-for-one. All three
-- are a **pure projection** -- every row is fully determined by the
-- current spec tree, so a reimport safely deletes and reinserts them
-- wholesale in one transaction, no reconciliation needed. This is
-- deliberately unlike `9b-2`'s planned `repository_change`, which is a
-- hybrid of git-declared scope and execution state mutated by agents; a
-- wholesale replace there would silently reset progress on every push,
-- which is why that table (when it lands) reconciles on a stable key
-- instead. `spec_requirement` has no such mutable half yet, so it doesn't
-- need that machinery.
--
-- `position` on all three levels preserves the source file's own order
-- (capability directory order, then heading order within the file) --
-- Postgres gives no ordering guarantee across a DELETE+INSERT cycle, and
-- the order requirements and scenarios appear in the file is meaningful
-- to a human or agent reading them back.
--
-- **`requirement_key` carries D5 as a database guarantee, not only an
-- import-time check.** `crates/spec::check_unique_ids` already rejects a
-- duplicate requirement ID across two capabilities of one System before
-- this table is ever touched (9a-3's own `ParseError`/`Err` split), but
-- `UNIQUE (repo_id, requirement_key)` below means the platform's central
-- claim -- one requirement id is claimed once across a System's whole
-- spec repository -- cannot be violated even by a future caller that
-- forgets to call the parser's check, or that inserts through some other
-- path entirely. `UNIQUE (capability_id, requirement_key)` alone would
-- only forbid a duplicate *within* one capability file, which is not the
-- guarantee D5 makes. `is_stable` mirrors `RequirementId::{Stable,
-- Provisional}` -- a provisional key still occupies `requirement_key` (it
-- is a real, if temporary, identity) and is still subject to the same
-- uniqueness, since two capabilities colliding on a provisional key would
-- mean two capability directories share a name, which is equally
-- unprojectable.
--
-- `spec_finding` is where the parser's "degrade, don't refuse" design
-- (9a-3: `FindingKind::{MissingId, MisplacedId, MalformedId}`) lands --
-- without a persisted findings table, a successfully-parsed-but-imperfect
-- spec would have nowhere to surface its authoring slips, and the whole
-- point of projecting a requirement under a provisional key instead of
-- refusing it is that the problem stays *visible*. Findings belong to the
-- whole import (`repo_id`), not to one requirement row, because a
-- misplaced-id finding by definition may not have settled on any real
-- requirement to attach to.

--changeset ai-author:0065-spec-projection
CREATE TABLE spec_source (
    repo_id UUID PRIMARY KEY REFERENCES repository(id) ON DELETE CASCADE,
    system_id UUID REFERENCES organization(id) ON DELETE SET NULL,
    scope TEXT NOT NULL CHECK (scope IN ('SYSTEM', 'REPOSITORY')),
    source_sha TEXT NOT NULL,
    last_good_sha TEXT,
    parse_error TEXT,
    imported_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE spec_capability (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES spec_source (repo_id) ON DELETE CASCADE,
    capability_key TEXT NOT NULL,
    title TEXT,
    purpose TEXT,
    position INT NOT NULL,
    UNIQUE (repo_id, capability_key)
);

CREATE TABLE spec_requirement (
    id UUID PRIMARY KEY,
    capability_id UUID NOT NULL REFERENCES spec_capability (id) ON DELETE CASCADE,
    -- Denormalised from `spec_capability.repo_id` so the D5 uniqueness
    -- constraint below can be expressed without a cross-table subquery --
    -- Postgres `UNIQUE` cannot reach through a foreign key. Always set to
    -- the same value as the parent capability's `repo_id`; the store is
    -- the only writer and keeps the two in lockstep on every insert.
    repo_id UUID NOT NULL REFERENCES spec_source (repo_id) ON DELETE CASCADE,
    requirement_key TEXT NOT NULL,
    is_stable BOOLEAN NOT NULL,
    name TEXT NOT NULL,
    text TEXT NOT NULL,
    position INT NOT NULL,
    UNIQUE (capability_id, requirement_key),
    -- D5, enforced as a database guarantee: one requirement id is claimed
    -- once across the whole System's spec repository, not merely once per
    -- capability file. See this migration's own header comment.
    UNIQUE (repo_id, requirement_key)
);

CREATE TABLE spec_scenario (
    id UUID PRIMARY KEY,
    requirement_id UUID NOT NULL REFERENCES spec_requirement (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    text TEXT NOT NULL,
    position INT NOT NULL
);
CREATE INDEX spec_scenario_requirement_id_idx ON spec_scenario (requirement_id, position);

CREATE TABLE spec_finding (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES spec_source (repo_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('MISSING_ID', 'MISPLACED_ID', 'MALFORMED_ID')),
    requirement_name TEXT,
    detail TEXT NOT NULL
);
CREATE INDEX spec_finding_repo_id_idx ON spec_finding (repo_id);

--rollback DROP INDEX spec_finding_repo_id_idx;
--rollback DROP TABLE spec_finding;
--rollback DROP INDEX spec_scenario_requirement_id_idx;
--rollback DROP TABLE spec_scenario;
--rollback DROP TABLE spec_requirement;
--rollback DROP TABLE spec_capability;
--rollback DROP TABLE spec_source;
