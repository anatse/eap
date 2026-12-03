--liquibase formatted sql

-- Phase 7 (7B, `ARCHITECTURE.md` §4.13's "Code Intelligence Graph (SCIP)":
-- "Per-push defs/refs/call-graph/ownership index as a read-model"). Owned
-- directly by `crates/intelligence`, the same "domain-specific table, not
-- routed through `metadata`" convention `webhook_config`/
-- `personal_access_token`/`agent_provenance` already use.
--
-- One row per (symbol, occurrence) pair from a real `rust-analyzer scip`
-- run — a definition or a reference, both stored the same way
-- (`is_definition` distinguishes them), matching SCIP's own data model
-- (`scip.Occurrence`/`scip.SymbolInformation`) rather than inventing a
-- narrower one. `commit_sha` is part of the row, not a separate
-- versioned-index concept: re-indexing the same commit is idempotent
-- (delete-then-insert for that `(repo_id, commit_sha)` pair, in one
-- transaction — `crates/intelligence`'s own doc), and querying "the
-- current index" just means the most recently indexed commit for a repo,
-- not a feature this schema needs to encode specially.

--changeset ai-author:0026-code-symbol-occurrence-table
CREATE TABLE code_symbol_occurrence (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    commit_sha TEXT NOT NULL,
    -- SCIP's own symbol string (e.g. "rust-analyzer cargo git 0.0.0
    -- GitBackend#create_repo()."), the real, stable identifier
    -- `find_code_references`'s exact-match path queries against.
    symbol TEXT NOT NULL,
    -- (optional) human-facing name from `SymbolInformation.display_name`
    -- -- only present on the document that actually defines the symbol,
    -- so most reference-only occurrences carry NULL here; the ILIKE
    -- fallback path only ever needs to match a defining document's row.
    display_name TEXT,
    relative_path TEXT NOT NULL,
    is_definition BOOLEAN NOT NULL,
    start_line INT NOT NULL,
    start_char INT NOT NULL,
    end_line INT NOT NULL,
    end_char INT NOT NULL
);

-- The two real read patterns `crates/intelligence` actually needs: "every
-- occurrence of this symbol in this repo's current index" (exact-match,
-- the common case) and the ILIKE-on-display_name fallback query, which
-- still narrows by repo_id first.
CREATE INDEX code_symbol_occurrence_repo_symbol_idx ON code_symbol_occurrence (repo_id, symbol);
CREATE INDEX code_symbol_occurrence_repo_commit_idx ON code_symbol_occurrence (repo_id, commit_sha);

--rollback DROP INDEX code_symbol_occurrence_repo_commit_idx;
--rollback DROP INDEX code_symbol_occurrence_repo_symbol_idx;
--rollback DROP TABLE code_symbol_occurrence;
