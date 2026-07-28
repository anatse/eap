--liquibase formatted sql

-- Phase 1 (P1-4, `P1-T3a`): hierarchical orgs (`ARCHITECTURE.md` §4.4a).
-- `path` is a Postgres `ltree` materialized from each ancestor's `slug`,
-- dot-joined (e.g. `acme.platform.backend`) — gives indexed
-- ancestor/descendant queries (`path <@ '...'`, `path @> '...'`) directly
-- in SQL, no recursive CTEs, no separate closure table to keep in sync.
--
-- `slug` (not `name`) is what gets concatenated into `path`: ltree labels
-- only permit `[A-Za-z0-9_]`, a stricter charset than the free-text display
-- `name`, so the two are kept separate (`common::OrgSlug` enforces this
-- charset in Rust; the DB constrains it too, since nothing stops a second,
-- non-Rust writer). Sibling `slug`s must be unique so the concatenated
-- `path` is globally unique by construction, without a separate check
-- constraint on `path` itself.
--
-- Two triggers maintain `path`, each its own changeset with
-- `splitStatements:false` — Liquibase's raw-SQL parser otherwise chops a
-- plpgsql function body at its first internal `;`, since it doesn't parse
-- `$$...$$` dollar-quoting:
--   1. `organization_set_path` (BEFORE INSERT OR UPDATE OF parent_id, slug)
--      computes this row's own `path` from its (possibly just-changed)
--      parent and slug.
--   2. `organization_cascade_path` (AFTER UPDATE OF parent_id, slug)
--      rewrites every *descendant*'s `path` to match — required for both a
--      move (parent_id changes, the whole subtree's ancestor prefix
--      changes) and a rename (slug changes, same effect one level up).
--      Split into BEFORE/AFTER because only an AFTER trigger can safely
--      touch *other* rows (BEFORE triggers only control the row already
--      being written); comparing OLD.path/NEW.path in the AFTER trigger
--      (rather than gating on "OF path") is what makes it fire correctly
--      even though the application-level UPDATE never mentions `path`
--      directly, only `parent_id`/`slug`.

--changeset ai-author:0007-organization-table
CREATE EXTENSION IF NOT EXISTS ltree;

CREATE TABLE organization (
    id UUID PRIMARY KEY,
    parent_id UUID NULL REFERENCES organization(id),
    name TEXT NOT NULL,
    slug TEXT NOT NULL CHECK (slug ~ '^[A-Za-z0-9_]+$'),
    path LTREE NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Sibling slugs must be unique so the concatenated `path` is unique by
-- construction. Partial indexes (not a plain `UNIQUE(parent_id, slug)`)
-- because Postgres treats every `NULL parent_id` as distinct under a plain
-- unique index — two root orgs could otherwise share a slug.
CREATE UNIQUE INDEX organization_parent_slug_key ON organization (parent_id, slug) WHERE parent_id IS NOT NULL;
CREATE UNIQUE INDEX organization_root_slug_key ON organization (slug) WHERE parent_id IS NULL;

-- Belt-and-suspenders: `path` is also unique in practice (guaranteed by the
-- slug-uniqueness indexes above plus a correct trigger), but a real index
-- on it directly is cheap and catches a trigger bug loudly instead of
-- silently producing two orgs at the same path.
CREATE UNIQUE INDEX organization_path_key ON organization (path);
-- The actual ancestor/descendant query index (`<@`/`@>`), per
-- `ARCHITECTURE.md` §4.4a.
CREATE INDEX organization_path_gist_idx ON organization USING GIST (path);

--rollback DROP INDEX organization_path_gist_idx;
--rollback DROP INDEX organization_path_key;
--rollback DROP INDEX organization_root_slug_key;
--rollback DROP INDEX organization_parent_slug_key;
--rollback DROP TABLE organization;

--changeset ai-author:0007-organization-set-path-fn splitStatements:false
CREATE FUNCTION organization_set_path() RETURNS TRIGGER AS $$
DECLARE
    parent_path LTREE;
BEGIN
    IF NEW.parent_id IS NULL THEN
        NEW.path := text2ltree(NEW.slug);
    ELSE
        SELECT path INTO parent_path FROM organization WHERE id = NEW.parent_id;
        IF parent_path IS NULL THEN
            RAISE EXCEPTION 'parent organization % not found', NEW.parent_id;
        END IF;
        NEW.path := parent_path || text2ltree(NEW.slug);
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

--rollback DROP FUNCTION organization_set_path();

--changeset ai-author:0007-organization-set-path-trigger
CREATE TRIGGER organization_set_path_trigger
    BEFORE INSERT OR UPDATE OF parent_id, slug ON organization
    FOR EACH ROW EXECUTE FUNCTION organization_set_path();

--rollback DROP TRIGGER organization_set_path_trigger ON organization;

--changeset ai-author:0007-organization-cascade-path-fn splitStatements:false
CREATE FUNCTION organization_cascade_path() RETURNS TRIGGER AS $$
BEGIN
    IF NEW.path IS DISTINCT FROM OLD.path THEN
        -- Every descendant's path had OLD.path as its prefix; replace that
        -- prefix with NEW.path and keep the rest of each descendant's own
        -- subpath unchanged. `subpath(path, nlevel(OLD.path))` strips
        -- exactly the ancestor prefix being replaced, regardless of how
        -- many levels deep the descendant sits — one `UPDATE` reaches
        -- every depth, no recursion needed, since `<@` matches a
        -- descendant at any depth below `OLD.path`.
        UPDATE organization
        SET path = NEW.path || subpath(path, nlevel(OLD.path))
        WHERE path <@ OLD.path AND id <> NEW.id;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

--rollback DROP FUNCTION organization_cascade_path();

--changeset ai-author:0007-organization-cascade-path-trigger
CREATE TRIGGER organization_cascade_path_trigger
    AFTER UPDATE OF parent_id, slug ON organization
    FOR EACH ROW EXECUTE FUNCTION organization_cascade_path();

--rollback DROP TRIGGER organization_cascade_path_trigger ON organization;
