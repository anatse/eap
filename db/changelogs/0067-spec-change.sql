--liquibase formatted sql

-- Phase 9, task 9b-1 (`tasks/phase-9-context.md` decisions D2/D6/D9/D17):
-- the Postgres projection of `openspec/changes/<slug>/`. Same "git is the
-- source of truth, this is a pure projection" discipline as `0065`'s
-- `spec_source`/`spec_capability`/`spec_requirement`/`spec_scenario` --
-- `crates/spec::SpecStore::replace_changes` deletes and reinserts
-- wholesale in one transaction, keyed by `repo_id` (there is exactly one
-- current set of changes per repo, not one row per historical commit).
--
-- `spec_change.repo_id` references `spec_source (repo_id)`, not
-- `repository (id)` directly -- a change lives in the same `openspec/`
-- tree as the specs it targets, so it only ever makes sense once that
-- repo's spec projection exists at all. `apps/server/src/spec_import.rs`
-- (9a-5's own trigger, extended by 9b-1) guarantees the ordering: it
-- upserts `spec_source` (even with zero capabilities, when
-- `openspec/specs/` happens to be absent but `openspec/changes/` is
-- present) *before* ever calling `replace_changes` in the same import
-- pass, so the FK is always satisfiable by the time it's checked.
--
-- `system_id` is **NOT NULL**, unlike `spec_source.system_id` -- a change
-- is inherently a System-level concept (D6: `spec_change` is deliberately
-- a separate entity from a future `repository_change`, because a change
-- may span many repositories). A repository that carries
-- `openspec/changes/` but is not bound as any System's `role = 'SPEC'`
-- member (`spec::SpecScope::Repository`) has no System to hang a change
-- off of, so `spec_import` simply does not project its changes in that
-- case -- there is nothing dishonest about this, since D14's whole model
-- of "a System's specs live in a dedicated spec repository" already
-- implies changes belong to that same System.
--
-- **No `parent_change_id` -- D17.** `spec_change` is the top executable
-- change unit; it is not permanently identified with "Initiative," and a
-- self-referencing FK would make the row polymorphic (container-or-leaf,
-- every query having to know which). Grouping is deferred to a future
-- additive `initiative` table with a nullable FK *into* it, which is a
-- trivial migration; unwinding a self-reference later would not be.
--
-- `UNIQUE (system_id, slug)` is the real identity: **the slug, never the
-- directory basename.** An archived change lives at
-- `openspec/changes/archive/<YYYY-MM-DD>-<slug>/` (confirmed by running
-- `openspec archive` for real, 9a-2 spike) -- the date prefix is an
-- archival fact (`archived_at`), not identity, so the same change must
-- resolve to the same `(system_id, slug)` row whether it is currently
-- active or archived. `created_from_sha` is the sha of the push this
-- particular projection was read at (there is no git-native way to
-- recover "the commit that first authored this change" without a blame
-- walk, which is out of scope here) -- it is provenance of the
-- projection, not a baseline; `9b-3`'s `spec_change_snapshot` is where a
-- real immutable baseline across every scoped repository will live.
--
-- `spec_change_delta` mirrors a delta file's own `### Requirement:`
-- shape one-for-one, the same way `spec_requirement` mirrors a capability
-- file's -- **but deliberately carries no foreign key to
-- `spec_requirement`.** An `ADDED` delta is by definition about a
-- requirement the System's specs do not have yet; `MODIFIED`/`REMOVED`
-- may just as legitimately be projected before the push that would
-- satisfy them, or reference something later renamed. A dangling
-- `requirement_key` is normal, not a projection error (D9: link by
-- stable id, never by name, but that does not imply the id must already
-- resolve to something -- real coverage/drift analysis is 9f's job).
-- `operation` is `TEXT` + `CHECK`, matching `system_repository.role`'s
-- own precedent (`0064`) rather than a Postgres enum type.
--
-- `spec_change_task` mirrors `tasks.md`'s own checklist shape: `section`
-- is the `## <heading>` a task fell under (nullable -- a checklist with
-- no headings at all is still a valid tasks.md), `number` the leading
-- ordinal (`"1.1"`, nullable -- a hand-written task need not carry one),
-- `done` reflecting `[x]` vs `[ ]`. No FK to anything: a task is not
-- linked to any particular delta, matching `tasks.md` itself being one
-- flat file per change, not one per capability.

--changeset ai-author:0067-spec-change
CREATE TABLE spec_change (
    id UUID PRIMARY KEY,
    system_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES spec_source (repo_id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    title TEXT,
    proposal TEXT,
    created_from_sha TEXT NOT NULL,
    archived_at TIMESTAMPTZ,
    UNIQUE (system_id, slug)
);
CREATE INDEX spec_change_repo_id_idx ON spec_change (repo_id);

CREATE TABLE spec_change_delta (
    id UUID PRIMARY KEY,
    spec_change_id UUID NOT NULL REFERENCES spec_change (id) ON DELETE CASCADE,
    capability_key TEXT NOT NULL,
    -- Deliberately *not* a foreign key into spec_requirement -- see this
    -- migration's own header comment (D9).
    requirement_key TEXT NOT NULL,
    operation TEXT NOT NULL CHECK (operation IN ('ADDED', 'MODIFIED', 'REMOVED')),
    name TEXT NOT NULL,
    text TEXT NOT NULL,
    position INT NOT NULL
);
CREATE INDEX spec_change_delta_spec_change_id_idx ON spec_change_delta (spec_change_id, position);

CREATE TABLE spec_change_task (
    id UUID PRIMARY KEY,
    spec_change_id UUID NOT NULL REFERENCES spec_change (id) ON DELETE CASCADE,
    section TEXT,
    number TEXT,
    text TEXT NOT NULL,
    done BOOLEAN NOT NULL,
    position INT NOT NULL
);
CREATE INDEX spec_change_task_spec_change_id_idx ON spec_change_task (spec_change_id, position);

--rollback DROP INDEX spec_change_task_spec_change_id_idx;
--rollback DROP TABLE spec_change_task;
--rollback DROP INDEX spec_change_delta_spec_change_id_idx;
--rollback DROP TABLE spec_change_delta;
--rollback DROP INDEX spec_change_repo_id_idx;
--rollback DROP TABLE spec_change;
