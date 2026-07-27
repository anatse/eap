--liquibase formatted sql

-- Phase 0 (P0-4): the minimal metadata row per repo — id, slug, disk
-- path. Grows into the full schema (ARCHITECTURE.md §4.4) in later
-- phases; this is deliberately just enough for the repo-creation API.

--changeset ai-author:0001-create-repository-table
CREATE TABLE repository (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    slug TEXT NOT NULL UNIQUE,
    disk_path TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
--rollback DROP TABLE repository;
