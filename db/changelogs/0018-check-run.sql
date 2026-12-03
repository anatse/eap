--liquibase formatted sql

-- Phase 2 (P2-8, `P2-T6, part 1`, `ARCHITECTURE.md` §3.3/§4.2a): the Check
-- Run API's storage. Inbound half of the two-seam CI/CD integration --
-- "Merge Gate reads these rows generically -- it has no idea, and doesn't
-- need one, whether Jenkins or ArgoCD sent them."
--
-- **Keyed by commit SHA, not by MR** -- `ARCHITECTURE.md`'s own ER
-- design, already load-bearing for P2-9: the same SHA can be the head of
-- several MRs or none, so a check result belongs to the commit, and any
-- MR whose head happens to match resolves its checks by joining on that.
--
-- `UNIQUE (repo_id, sha, context)` is the real business key -- one row
-- per (commit, named check), e.g. "jenkins/build" or "argocd/deploy" --
-- and is what `apps/server::check_runs`'s upsert (`POST`/`PATCH` both
-- upsert on this key; see that module's own doc for why they're not
-- differentiated further) writes through.
--
-- `conclusion` is nullable -- only meaningful once `status = 'completed'`
-- (a `queued`/`in_progress` check has no conclusion yet); enforced at the
-- application layer, not a DB CHECK, matching how `merge_request`'s own
-- application-layer state machine is the norm here, not a database
-- constraint doing double duty as business logic.
--
-- `check_annotation` cascades from `mr_status_check`, not from
-- `repository` -- each report (`POST`/`PATCH`) replaces its check's own
-- annotation set wholesale (a fresh, complete snapshot of that check's
-- current findings, not an accumulating log), so deleting the parent
-- check row is the natural way its annotations go with it.

--changeset ai-author:0018-mr-status-check-table
CREATE TABLE mr_status_check (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    sha TEXT NOT NULL,
    context TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'in_progress', 'completed')),
    conclusion TEXT CHECK (conclusion IN ('success', 'failure', 'neutral', 'cancelled', 'timed_out', 'action_required', 'stale')),
    details_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    target_url TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (repo_id, sha, context)
);

CREATE INDEX mr_status_check_repo_sha_idx ON mr_status_check (repo_id, sha);

--rollback DROP INDEX mr_status_check_repo_sha_idx;
--rollback DROP TABLE mr_status_check;

--changeset ai-author:0018-check-annotation-table
CREATE TABLE check_annotation (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    check_id UUID NOT NULL REFERENCES mr_status_check(id) ON DELETE CASCADE,
    file_path TEXT NOT NULL,
    line INT NOT NULL,
    message TEXT NOT NULL
);

CREATE INDEX check_annotation_check_id_idx ON check_annotation (check_id);

--rollback DROP INDEX check_annotation_check_id_idx;
--rollback DROP TABLE check_annotation;
