--liquibase formatted sql

-- NF-34 (`tasks/new_features_plan.md` §3.9): Git LFS. `ARCHITECTURE.md`'s
-- own ERD already names this entity (`REPOSITORY ||--o{ LFS_OBJECT_META :
-- tracks`) -- this migration is that table, not a new design.
--
-- Written once, by the real Batch API's "verify" step
-- (`apps/server::lfs`), never by the "you may now upload" response
-- itself -- a presigned upload goes client -> object store directly, so
-- this row only exists once the server has independently confirmed
-- (`BlobStore::stat`) the object is really there. `oid` is a real content
-- hash (sha256, git-lfs's own spec), so `(repo_id, oid)` is a natural
-- composite key -- the same "a content hash is its own idempotency key"
-- reasoning `commit_index`'s own `sha` primary key already uses.

--changeset ai-author:0040-lfs-object-meta
CREATE TABLE lfs_object_meta (
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    oid TEXT NOT NULL,
    size BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, oid)
);

--rollback DROP TABLE lfs_object_meta;
