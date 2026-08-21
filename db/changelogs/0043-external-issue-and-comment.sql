--liquibase formatted sql

-- NF-39 (`tasks/new_features_plan.md` §3.9/§5.1): platform-specific
-- metadata importers -- issues/MR/comments. §5.1's own product-owner
-- answer named GitLab as the first source platform; `source_platform` is
-- still a plain column, not a single-value enum, since "three different
-- jobs" (§3.9's own framing) implies a second platform is real future
-- scope, not a hypothetical.
--
-- Deliberately its own new entity, not folded into this platform's
-- native `merge_request`/`mr_review` tables: an imported GitLab issue or
-- merge request is a **historical record** with no corresponding git
-- ref this platform manages (the source repository may have long since
-- deleted the branch, or never had one push through this platform at
-- all) -- conflating it with `merge_request` (tied to real git branches
-- this platform's own Merge Gate/webhooks/CI act on) would let an
-- inert, read-only import silently participate in live merge machinery
-- it was never meant to. `kind` distinguishes issue vs. merge_request
-- within one table (both are "an external metadata record with a title,
-- a body, an author, comments, and a state" -- the same shape GitHub's
-- own API treats a PR as "an issue with extra fields") rather than two
-- near-duplicate tables.
--
-- `(repo_id, source_platform, kind, external_id)` unique: an import is
-- re-runnable (a repo's history keeps growing on the source platform),
-- and re-importing must update existing rows in place, not duplicate
-- them -- the same "a stable external id is its own idempotency key"
-- reasoning `lfs_object_meta`'s own `(repo_id, oid)` key already uses.
-- `external_id` is TEXT, not INT: GitLab's own REST API uses a numeric
-- `iid` today, but a stable cross-platform key must not assume every
-- future source platform's ids are numeric.

--changeset ai-author:0043-external-issue-and-comment
CREATE TABLE external_issue (
    id UUID PRIMARY KEY,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    source_platform TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('issue', 'merge_request')),
    external_id TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT,
    state TEXT NOT NULL,
    author TEXT,
    external_url TEXT NOT NULL,
    external_created_at TIMESTAMPTZ NOT NULL,
    imported_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, source_platform, kind, external_id)
);

CREATE TABLE external_issue_comment (
    id UUID PRIMARY KEY,
    external_issue_id UUID NOT NULL REFERENCES external_issue(id) ON DELETE CASCADE,
    external_comment_id TEXT NOT NULL,
    author TEXT,
    body TEXT NOT NULL,
    external_created_at TIMESTAMPTZ NOT NULL,
    UNIQUE (external_issue_id, external_comment_id)
);

--rollback DROP TABLE external_issue_comment;
--rollback DROP TABLE external_issue;
