--liquibase formatted sql

-- Backlog item 8 (tasks/impr_and_errors.md's own "Наброски" list):
-- "Создание релизов и тегов, прикрепление артефактов, артефакты также
-- могут быть прикреплены через ci/cd джобу."
--
-- A release names a real tag and a real commit it was cut from --
-- `target_commit` is the resolved oid *at creation time*, frozen forever
-- (GitHub's own real semantics: a release points at a specific commit,
-- not a live tag that could in principle move under a lightweight tag).
-- The tag itself is a real git ref (`refs/tags/<tag_name>`) -- either one
-- that already existed, or one this feature creates the same way
-- `branches.rs::create_branch` already creates a branch ref, just under
-- `refs/tags/` instead of `refs/heads/`.

--changeset ai-author:0061-release
CREATE TABLE release (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    tag_name TEXT NOT NULL,
    target_commit TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    draft BOOLEAN NOT NULL DEFAULT false,
    prerelease BOOLEAN NOT NULL DEFAULT false,
    author_subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, tag_name)
);

--rollback DROP TABLE release;

--changeset ai-author:0061-release-asset
-- One row per attached artifact -- `uploaded` is false the instant the
-- row is created (a presigned PUT URL handed out, nothing landed yet)
-- and flips true only once `PostgresBlobStore::stat` independently
-- confirms the real object exists at the real size the caller claimed --
-- the same "server verifies, never trusts a client's own claim" posture
-- `lfs_object_meta`/`lfs.rs::verify` already established for LFS blobs.
-- `size_bytes` starts at the caller's own claimed size and is overwritten
-- with the real `stat`-reported size at verification -- never trusted
-- from the client alone once a real object exists to check it against.
CREATE TABLE release_asset (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    release_id UUID NOT NULL REFERENCES release(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    content_type TEXT,
    size_bytes BIGINT NOT NULL DEFAULT 0,
    uploaded BOOLEAN NOT NULL DEFAULT false,
    author_subject TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (release_id, name)
);

--rollback DROP TABLE release_asset;
