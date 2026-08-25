--liquibase formatted sql

-- Phase 8, 8a-5 (`ARCHITECTURE.md` §4.14, `tasks/architecture-model-plan.md`
-- §2). Owned directly by `crates/architecture`, the same "domain-specific
-- table, not routed through `metadata`" convention `code_symbol_occurrence`/
-- `secret`/`webhook_config` already use.
--
-- `architecture.yaml` in a repository is the source of truth; these tables
-- are its projection, rebuilt on every push to the repo's default branch --
-- rows here are never written by hand, only replaced wholesale from a fresh
-- parse (plan §2's own words: "not edited directly, rebuilt from the file").
--
-- `arch_source` is one row per repository that has ever declared an
-- `architecture.yaml`, and is the load-bearing piece for plan §9's "reimport
-- by fact, not by monotonicity" and §8.15's "a broken file on push is
-- recorded, never rejected, never wipes the previous good projection":
--   - `source_sha`      the commit sha of the most recent import *attempt*,
--                       good or bad -- what a consumer compares its own
--                       pushed sha against to decide whether to reimport.
--   - `last_good_sha`   the commit sha of the most recent *successful*
--                       parse; NULL if this repo has never had one.
--   - `parse_error`     set on a failed attempt, cleared on a successful
--                       one. Its own existence (a row with `parse_error`
--                       set and no `arch_element` rows) is what
--                       distinguishes "declared, currently broken" (a
--                       first-ever import that fails to parse) from "never
--                       declared anything" (no row at all).
-- No separate `arch_model` header row: `arch_source` already carries
-- everything 8a needs (`org_id`, `source_sha`) and nothing here uses the
-- plan's own sketched `version` field yet -- added if a later slice
-- actually needs it, not speculatively.
--
-- `arch_binding.repo` is free text (the repo name/slug as written in
-- `architecture.yaml`, e.g. "billing-api"), not a foreign key to this
-- platform's own `repository.id` -- resolving that name to a real `RepoId`
-- (for authorization and for 8d's conformance sverka) is a later task's
-- job, not this migration's. Likewise `arch_binding` is `{repo, path_glob}`
-- pairs, not the plan's literally-sketched flat `kind | value` shape --
-- `symbol`/`image` binding kinds are out of 8a's scope entirely (see
-- `crates/architecture/src/parser.rs`'s own module doc and
-- `tasks/phase-8-context.md`'s 2026-08-25 entry for the full reasoning).

--changeset ai-author:0047-arch-source
CREATE TABLE arch_source (
    repo_id UUID PRIMARY KEY REFERENCES repository(id) ON DELETE CASCADE,
    org_id UUID,
    source_sha TEXT NOT NULL,
    last_good_sha TEXT,
    parse_error TEXT,
    imported_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

--rollback DROP TABLE arch_source;

--changeset ai-author:0047-arch-element
CREATE TABLE arch_element (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES arch_source(repo_id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    parent_id UUID REFERENCES arch_element(id) ON DELETE CASCADE,
    UNIQUE (repo_id, name)
);

CREATE INDEX arch_element_repo_id_idx ON arch_element (repo_id);

--rollback DROP TABLE arch_element;

--changeset ai-author:0047-arch-binding
CREATE TABLE arch_binding (
    id UUID PRIMARY KEY,
    element_id UUID NOT NULL REFERENCES arch_element(id) ON DELETE CASCADE,
    repo TEXT NOT NULL,
    path_glob TEXT
);

CREATE INDEX arch_binding_element_id_idx ON arch_binding (element_id);

--rollback DROP TABLE arch_binding;

--changeset ai-author:0047-arch-relation
CREATE TABLE arch_relation (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES arch_source(repo_id) ON DELETE CASCADE,
    from_name TEXT NOT NULL,
    to_name TEXT NOT NULL,
    kind TEXT
);

CREATE INDEX arch_relation_repo_id_idx ON arch_relation (repo_id);

--rollback DROP TABLE arch_relation;
