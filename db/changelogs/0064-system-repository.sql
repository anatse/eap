--liquibase formatted sql

-- Phase 9, task 9a-1 (`tasks/phase-9-context.md` decisions D12/D13):
-- `system_repository` is the explicit engineering *composition* of a
-- System -- which repositories implement it, and in what capacity. This
-- is deliberately a **different relation** from `repository.org_id`,
-- which is *ownership* (which org node owns the repo, drives
-- authorization). A System may legitimately claim a repository owned
-- elsewhere in the org tree (the user's own real topology: shared
-- libraries wired in as git submodules across many services, each
-- needing to participate in several Systems at once), and one
-- repository may belong to several Systems simultaneously -- something
-- membership derived from the org `ltree` physically cannot express,
-- since a node has exactly one parent. Never conflate the two: reading
-- this table answers "what does this System consist of," never "who may
-- administer this repository."
--
-- `system_id` references `organization(id)`, not a new `system` table --
-- a System *is* an org node with `kind = 'SYSTEM'` (D1, `0063`). The
-- application layer (not a trigger -- see task 9a-1's own explicit
-- "enforce in the handler" instruction) is responsible for rejecting a
-- non-SYSTEM node here; the FK only needs it to be a real org row.
--
-- `role` is `TEXT` + `CHECK`, not a Postgres enum type (D13) -- matching
-- this codebase's own precedent (`agent_task.status`/`agent_task.priority`,
-- `arch_element.kind`) so that extending the vocabulary later is an
-- additive migration (`ALTER TABLE ... DROP CONSTRAINT` + re-add), never
-- an `ALTER TYPE`. A repo's role is scoped to the *membership row*, not
-- the repository itself, because the same repository can play a
-- different part in a different System (a shared library might be
-- `IMPLEMENTATION` in one System and `SDK` in another).
--
-- At most one `SPEC` repository per System (D14): a System's specs live
-- in one dedicated, neutral repository, never one of the implementation
-- repos (which would give it unearned special status). Zero `SPEC` rows
-- is a valid, ordinary state -- a System can exist before its spec
-- repository is wired in. Enforced with a partial unique index rather
-- than widening the primary key, since `role` is otherwise unconstrained
-- per row.

--changeset ai-author:0064-system-repository
CREATE TABLE system_repository (
    system_id UUID NOT NULL REFERENCES organization(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('SPEC', 'IMPLEMENTATION', 'INFRASTRUCTURE', 'DOCUMENTATION', 'TEST', 'SDK', 'OTHER')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (system_id, repo_id)
);

-- D14: a System may have at most one declared SPEC repository. Zero is
-- fine (partial index -- rows with any other role are unconstrained).
CREATE UNIQUE INDEX system_repository_one_spec_per_system_idx ON system_repository (system_id) WHERE role = 'SPEC';

-- The reverse lookup ("which Systems does this repository belong to") --
-- backs "one repository, several Systems" (D12), which the primary key's
-- own leading column (`system_id`) doesn't serve.
CREATE INDEX system_repository_repo_id_idx ON system_repository (repo_id);

--rollback DROP INDEX system_repository_repo_id_idx;
--rollback DROP INDEX system_repository_one_spec_per_system_idx;
--rollback DROP TABLE system_repository;
